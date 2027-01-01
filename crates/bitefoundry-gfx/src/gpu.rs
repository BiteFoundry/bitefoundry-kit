//! wgpu 31 device/surface setup and the two instanced draws (SDF quads, dual-atlas glyphs).

use std::fmt;
use std::hash::Hash;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytemuck::{Pod, Zeroable};
use wgpu::CurrentSurfaceTexture;
use winit::window::Window;

use crate::atlas::Atlas;

/// Pass 1 instance. Geometry in physical px, colors straight RGBA in the surface's encoding.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub struct QuadInstance {
    /// x, y, w, h
    pub bounds: [f32; 4],
    /// top-left, top-right, bottom-right, bottom-left
    pub corner_radii: [f32; 4],
    pub bg_rgba: [f32; 4],
    /// left, top, right, bottom
    pub border_widths: [f32; 4],
    pub border_rgba: [f32; 4],
    /// x0, y0, x1, y1
    pub clip_rect: [f32; 4],
    /// > 0 turns the quad into a soft shadow of `bg_rgba`.
    pub shadow_blur: f32,
}

/// Pass 2 instance. `uv_rect` is in atlas texels (x, y, w, h).
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
pub struct GlyphInstance {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub uv_rect: [f32; 4],
    pub fg_rgba: [f32; 4],
    pub clip_rect: [f32; 4],
    pub is_color: u32,
}

/// What one `Gpu::render` call did besides drawing.
pub struct Frame {
    /// Nothing was presented because the surface had to be reconfigured or recreated first;
    /// the caller should request one more redraw.
    pub retry: bool,
    /// `queue.present` ran for this frame. `false` on every skip path (0x0 surface, `Outdated`,
    /// `Lost`, `Timeout`, `Occluded`): nothing new reached the screen.
    pub presented: bool,
    /// Time spent blocked in `get_current_texture` and `present` (vsync, compositor). It is
    /// part of the frame's wall time but not of its CPU submission work.
    pub blocked: Duration,
}

/// One layer of a frame: its quads, and its glyphs over them.
#[derive(Clone, Copy, Default)]
pub struct Layer<'a> {
    pub quads: &'a [QuadInstance],
    pub glyphs: &'a [GlyphInstance],
}

/// Why `Gpu::new` could not set up drawing to a window.
#[derive(Debug)]
pub enum GpuError {
    /// The window has no GPU surface, e.g. because no graphics API is installed.
    Surface(wgpu::CreateSurfaceError),
    /// No GPU can present to the window.
    Adapter(wgpu::RequestAdapterError),
    /// The GPU was found but could not be opened.
    Device(wgpu::RequestDeviceError),
    /// The GPU offers no color format this renderer can draw in.
    Format,
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let driver = if cfg!(windows) {
            "install or update the graphics driver (DirectX 12 or Vulkan)"
        } else if cfg!(target_os = "macos") {
            "a Mac with Metal is needed"
        } else {
            "install a Vulkan driver (e.g. the package mesa-vulkan-drivers)"
        };
        match self {
            Self::Surface(e) => write!(f, "cannot create a GPU surface: {e}; {driver}"),
            Self::Adapter(e) => write!(f, "no GPU can draw to this window: {e}; {driver}"),
            Self::Device(e) => write!(f, "cannot open the GPU: {e}; {driver}"),
            Self::Format => write!(f, "the GPU has no usable window color format; {driver}"),
        }
    }
}

impl std::error::Error for GpuError {}

pub struct Gpu {
    window: Arc<Window>,
    instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    painter: Painter,
}

/// The UI pass and all it draws from. It needs no surface: `Gpu` paints window frames with it.
struct Painter {
    globals: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    atlas_layout: wgpu::BindGroupLayout,
    atlas: AtlasTextures,
    quad_pipeline: wgpu::RenderPipeline,
    glyph_pipeline: wgpu::RenderPipeline,
    quad_buffer: wgpu::Buffer,
    glyph_buffer: wgpu::Buffer,
}

type Underlay<'a> = dyn FnOnce(
        &wgpu::Device,
        &wgpu::Queue,
        &mut wgpu::CommandEncoder,
        &wgpu::TextureView,
        (u32, u32),
        wgpu::TextureFormat,
    ) + 'a;

/// What the UI pass is drawn onto.
enum Base<'a> {
    Clear([f32; 4]),
    Underlay(Box<Underlay<'a>>),
}

impl Base<'_> {
    /// Records the underlay, if there is one, and gives the load op that keeps it.
    fn record(
        self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
    ) -> wgpu::LoadOp<wgpu::Color> {
        match self {
            Self::Clear(clear) => {
                let [r, g, b, a] = clear.map(f64::from);
                wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a })
            }
            Self::Underlay(underlay) => {
                let target = view.texture();
                let size = (target.width(), target.height());
                underlay(device, queue, encoder, view, size, target.format());
                wgpu::LoadOp::Load
            }
        }
    }
}

/// Mask (R8Unorm) and color (Rgba8Unorm) atlas textures, bound together in one bind group.
struct AtlasTextures {
    side: u32,
    mask: wgpu::Texture,
    color: wgpu::Texture,
    bind: wgpu::BindGroup,
}

impl Gpu {
    pub fn new(window: Arc<Window>) -> Result<Self, GpuError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(window.clone())
            .map_err(GpuError::Surface)?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(GpuError::Adapter)?;
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))
            .map_err(GpuError::Device)?;

        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width, size.height)
            .ok_or(GpuError::Format)?;
        // Colors, glyph coverage and color-emoji texels are all blended in the display encoding,
        // so the target must not apply an sRGB transfer on write.
        let formats = surface.get_capabilities(&adapter).formats;
        config.format = formats
            .into_iter()
            .find(|f| !f.has_srgb_suffix())
            .ok_or(GpuError::Format)?;
        config.present_mode = wgpu::PresentMode::AutoVsync;

        let mut gpu = Self {
            painter: Painter::new(&device, config.format),
            window,
            instance,
            surface,
            device,
            queue,
            config,
        };
        gpu.resize(size.width, size.height);
        Ok(gpu)
    }

    /// Applies a new surface size. A 0x0 window (minimized) is remembered but never configured.
    pub fn resize(&mut self, width: u32, height: u32) {
        (self.config.width, self.config.height) = (width, height);
        if width == 0 || height == 0 {
            return;
        }
        self.surface.configure(&self.device, &self.config);
        self.painter.resize(&self.queue, width, height);
    }

    /// The device, for pipelines an underlay draws with.
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// The color format of every frame, for the pipelines and MSAA targets of an underlay.
    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    /// Draws and presents one frame.
    pub fn render<K: Copy + Eq + Hash>(
        &mut self,
        atlas: &mut Atlas<K>,
        clear: [f32; 4],
        quads: &[QuadInstance],
        glyphs: &[GlyphInstance],
    ) -> Frame {
        self.render_with_overlay(atlas, clear, quads, glyphs, &[], &[])
    }

    /// Draws and presents one frame with an overlay layer on top: after the main quads and
    /// glyphs, the overlay's quads and then its glyphs, by the same two pipelines. What the
    /// overlay covers (a modal sheet over a terminal) cannot show through it, glyphs included.
    pub fn render_with_overlay<K: Copy + Eq + Hash>(
        &mut self,
        atlas: &mut Atlas<K>,
        clear: [f32; 4],
        quads: &[QuadInstance],
        glyphs: &[GlyphInstance],
        overlay_quads: &[QuadInstance],
        overlay_glyphs: &[GlyphInstance],
    ) -> Frame {
        self.render_layers(
            atlas,
            clear,
            &layered(quads, glyphs, overlay_quads, overlay_glyphs),
        )
    }

    /// Draws and presents one frame of any number of layers, the first at the bottom. Each
    /// covers the ones before it, glyphs included: a tooltip over a menu over a modal sheet.
    pub fn render_layers<K: Copy + Eq + Hash>(
        &mut self,
        atlas: &mut Atlas<K>,
        clear: [f32; 4],
        layers: &[Layer],
    ) -> Frame {
        self.draw(atlas, Base::Clear(clear), layers)
    }

    /// Draws and presents one frame whose bottom layer is the caller's own passes (a CAD
    /// viewport, say). `underlay` gets the device, the queue, the frame's encoder, the surface
    /// view, its size in physical px and its format, and records passes that resolve into the
    /// view; its first one clears the view. The UI goes on top without clearing, layered as in
    /// `render_with_overlay`. On the skip paths of `Frame::presented` it is not called.
    pub fn render_with_underlay<K: Copy + Eq + Hash>(
        &mut self,
        atlas: &mut Atlas<K>,
        quads: &[QuadInstance],
        glyphs: &[GlyphInstance],
        overlay_quads: &[QuadInstance],
        overlay_glyphs: &[GlyphInstance],
        underlay: impl FnOnce(
            &wgpu::Device,
            &wgpu::Queue,
            &mut wgpu::CommandEncoder,
            &wgpu::TextureView,
            (u32, u32),
            wgpu::TextureFormat,
        ),
    ) -> Frame {
        self.draw(
            atlas,
            Base::Underlay(Box::new(underlay)),
            &layered(quads, glyphs, overlay_quads, overlay_glyphs),
        )
    }

    fn draw<K: Copy + Eq + Hash>(
        &mut self,
        atlas: &mut Atlas<K>,
        base: Base,
        layers: &[Layer],
    ) -> Frame {
        self.sync_atlas(atlas);
        if self.config.width == 0 || self.config.height == 0 {
            return Frame {
                retry: false,
                presented: false,
                blocked: Duration::ZERO,
            };
        }
        let acquiring = Instant::now();
        let acquired = self.surface.get_current_texture();
        let mut blocked = acquiring.elapsed();
        let (frame, suboptimal) = match acquired {
            CurrentSurfaceTexture::Success(frame) => (frame, false),
            CurrentSurfaceTexture::Suboptimal(frame) => (frame, true),
            CurrentSurfaceTexture::Outdated => {
                let size = self.window.inner_size();
                self.resize(size.width, size.height);
                return Frame {
                    retry: true,
                    presented: false,
                    blocked,
                };
            }
            CurrentSurfaceTexture::Lost => {
                self.surface = self
                    .instance
                    .create_surface(self.window.clone())
                    .expect("recreate wgpu surface");
                self.surface.configure(&self.device, &self.config);
                return Frame {
                    retry: true,
                    presented: false,
                    blocked,
                };
            }
            // Skip the frame; the next window event redraws. No retry loop.
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => {
                return Frame {
                    retry: false,
                    presented: false,
                    blocked,
                };
            }
            CurrentSurfaceTexture::Validation => {
                panic!("wgpu validation error while acquiring the surface texture")
            }
        };

        let view = frame.texture.create_view(&Default::default());
        let commands = self
            .painter
            .paint(&self.device, &self.queue, &view, base, layers);
        self.queue.submit([commands]);
        let presenting = Instant::now();
        self.queue.present(frame);
        blocked += presenting.elapsed();
        if suboptimal {
            self.surface.configure(&self.device, &self.config);
        }
        Frame {
            retry: false,
            presented: true,
            blocked,
        }
    }

    /// Recreates the textures after an atlas growth, then uploads at most 1 dirty row band per
    /// texture (mask + color) instead of issuing one `write_texture` per glyph.
    pub fn sync_atlas<K: Copy + Eq + Hash>(&mut self, atlas: &mut Atlas<K>) {
        self.painter.sync_atlas(&self.device, &self.queue, atlas);
    }
}

impl Painter {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout: &globals_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            }],
        });
        let atlas_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let atlas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("dual atlas"),
            entries: &[atlas_entry(0), atlas_entry(1)],
        });

        let quad_pipeline = pipeline(
            device,
            format,
            wgpu::include_wgsl!("shaders/quad.wgsl"),
            &[Some(&globals_layout)],
            &wgpu::vertex_attr_array![
                0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4,
                4 => Float32x4, 5 => Float32x4, 6 => Float32
            ],
            size_of::<QuadInstance>(),
        );
        let glyph_pipeline = pipeline(
            device,
            format,
            wgpu::include_wgsl!("shaders/glyph.wgsl"),
            &[Some(&globals_layout), Some(&atlas_layout)],
            &wgpu::vertex_attr_array![
                0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4,
                4 => Float32x4, 5 => Uint32
            ],
            size_of::<GlyphInstance>(),
        );

        Self {
            atlas: AtlasTextures::new(device, &atlas_layout, crate::atlas::INITIAL_SIDE),
            quad_buffer: instance_buffer(device, 64 * 1024),
            glyph_buffer: instance_buffer(device, 256 * 1024),
            globals,
            globals_bind,
            atlas_layout,
            quad_pipeline,
            glyph_pipeline,
        }
    }

    fn resize(&self, queue: &wgpu::Queue, width: u32, height: u32) {
        let viewport = [width as f32, height as f32, 0.0, 0.0];
        queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&viewport));
    }

    /// One frame's commands: `base`, then the UI pass over it with its layers in order.
    fn paint(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: &wgpu::TextureView,
        base: Base,
        layers: &[Layer],
    ) -> wgpu::CommandBuffer {
        let quads = layers.iter().map(|layer| layer.quads);
        upload(device, queue, &mut self.quad_buffer, quads);
        let glyphs = layers.iter().map(|layer| layer.glyphs);
        upload(device, queue, &mut self.glyph_buffer, glyphs);
        let mut encoder = device.create_command_encoder(&Default::default());
        let load = base.record(device, queue, &mut encoder, view);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_bind_group(0, &self.globals_bind, &[]);
        let counts = layers.iter().map(|l| (l.quads.len(), l.glyphs.len()));
        for (quads, glyphs) in ranges(counts) {
            pass.set_pipeline(&self.quad_pipeline);
            pass.set_vertex_buffer(0, self.quad_buffer.slice(..));
            pass.draw(0..4, quads);
            pass.set_pipeline(&self.glyph_pipeline);
            pass.set_bind_group(1, &self.atlas.bind, &[]);
            pass.set_vertex_buffer(0, self.glyph_buffer.slice(..));
            pass.draw(0..4, glyphs);
        }
        drop(pass);
        encoder.finish()
    }

    fn sync_atlas<K: Copy + Eq + Hash>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        atlas: &mut Atlas<K>,
    ) {
        let side = atlas.side();
        if side != self.atlas.side {
            self.atlas = AtlasTextures::new(device, &self.atlas_layout, side);
        }
        for band in atlas.dirty_bands().into_iter().flatten() {
            let texture = if band.is_color {
                &self.atlas.color
            } else {
                &self.atlas.mask
            };
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: 0,
                        y: band.y,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                band.data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(band.bytes_per_row),
                    rows_per_image: None,
                },
                wgpu::Extent3d {
                    width: side,
                    height: band.height,
                    depth_or_array_layers: 1,
                },
            );
        }
        atlas.clear_dirty();
    }
}

impl AtlasTextures {
    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, side: u32) -> Self {
        let texture = |label, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let mask = texture("mask atlas", wgpu::TextureFormat::R8Unorm);
        let color = texture("color atlas", wgpu::TextureFormat::Rgba8Unorm);
        let views = [&mask, &color].map(|t| t.create_view(&Default::default()));
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("dual atlas"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&views[0]),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&views[1]),
                },
            ],
        });
        Self {
            side,
            mask,
            color,
            bind,
        }
    }
}

fn pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    shader: wgpu::ShaderModuleDescriptor,
    bind_group_layouts: &[Option<&wgpu::BindGroupLayout>],
    attributes: &[wgpu::VertexAttribute],
    instance_size: usize,
) -> wgpu::RenderPipeline {
    let label = shader.label;
    let module = device.create_shader_module(shader);
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label,
        bind_group_layouts,
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label,
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: instance_size as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleStrip,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn instance_buffer(device: &wgpu::Device, size: u64) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("instances"),
        size,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

/// The two layers of `render_with_overlay` and `render_with_underlay`.
fn layered<'a>(
    quads: &'a [QuadInstance],
    glyphs: &'a [GlyphInstance],
    overlay_quads: &'a [QuadInstance],
    overlay_glyphs: &'a [GlyphInstance],
) -> [Layer<'a>; 2] {
    let overlay = Layer {
        quads: overlay_quads,
        glyphs: overlay_glyphs,
    };
    [Layer { quads, glyphs }, overlay]
}

/// The instances each layer draws, from its numbers of quads and glyphs: those of a layer follow
/// those of the one before it in both buffers. Empty layers draw nothing and are left out.
fn ranges(
    counts: impl Iterator<Item = (usize, usize)>,
) -> impl Iterator<Item = (Range<u32>, Range<u32>)> {
    let (mut quad, mut glyph) = (0, 0);
    counts
        .filter(|&counts| counts != (0, 0))
        .map(move |(quads, glyphs)| {
            let from = (quad, glyph);
            quad += quads as u32;
            glyph += glyphs as u32;
            (from.0..quad, from.1..glyph)
        })
}

/// Writes this frame's instances, one layer after the other, growing the buffer when the frame
/// outgrows it.
fn upload<'a, T: Pod>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    buffer: &mut wgpu::Buffer,
    layers: impl Iterator<Item = &'a [T]> + Clone,
) {
    let len = layers.clone().map(size_of_val).sum::<usize>() as u64;
    if buffer.size() < len {
        *buffer = instance_buffer(device, len.next_power_of_two());
    }
    let mut at = 0;
    for layer in layers.filter(|layer| !layer.is_empty()) {
        queue.write_buffer(buffer, at, bytemuck::cast_slice(layer));
        at += size_of_val(layer) as u64;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_layer_is_drawn_from_the_instances_that_follow_those_of_the_one_before_it() {
        let drawn = |counts: &[(usize, usize)]| ranges(counts.iter().copied()).collect::<Vec<_>>();
        // `render` has no overlay: one layer, the whole of both buffers.
        assert_eq!(drawn(&[(7, 40), (0, 0)]), [(0..7, 0..40)]);
        // An overlay of quads alone (a sheet with no text yet) is still a layer of its own.
        assert_eq!(drawn(&[(7, 40), (2, 0)]), [(0..7, 0..40), (7..9, 40..40)]);
        assert_eq!(drawn(&[(0, 0), (3, 12)]), [(0..3, 0..12)]);
        assert_eq!(
            drawn(&[(1, 2), (0, 5), (0, 0), (4, 1)]),
            [(0..1, 0..2), (1..1, 2..7), (1..5, 7..8)]
        );
        // Each write of a buffer starts where the one before it ended: on a whole instance, which
        // is a multiple of wgpu's 4-byte copy alignment for both instance types.
        assert_eq!(size_of::<QuadInstance>() % 4, 0);
        assert_eq!(size_of::<GlyphInstance>() % 4, 0);
    }

    const SIDE: u32 = 64;
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
    const BLUE: wgpu::Color = wgpu::Color::BLUE;

    /// One triangle over the lower left half of the target, drawn green at depth 0.2 and then
    /// red at depth 0.8.
    const SCENE: &str = "
        struct Out { @builtin(position) at: vec4<f32>, @location(0) color: vec4<f32> }
        @vertex fn vs(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Out {
            var corners = array(vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0));
            let far = f32(i);
            return Out(vec4(corners[v], 0.2 + 0.6 * far, 1.0), vec4(far, 1.0 - far, 0.0, 1.0));
        }
        @fragment fn fs(in: Out) -> @location(0) vec4<f32> { return in.color; }";

    fn target(device: &wgpu::Device, format: wgpu::TextureFormat, samples: u32) -> wgpu::Texture {
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
        device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: SIDE,
                height: SIDE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: if samples == 1 {
                usage | wgpu::TextureUsages::COPY_SRC
            } else {
                usage
            },
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }

    /// What a CAD viewport records: a 4x MSAA pass with depth, cleared and resolved into `view`.
    fn scene(
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
    ) {
        const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(SCENE.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: None,
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: 4,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: None,
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let [color, depth] =
            [format, DEPTH].map(|f| target(device, f, 4).create_view(&Default::default()));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color,
                depth_slice: None,
                resolve_target: Some(view),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(BLUE),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..2);
    }

    /// Paints one frame into `frame` as `Gpu::draw` does, with two UI quads and one overlay quad.
    fn paint(device: &wgpu::Device, queue: &wgpu::Queue, frame: &wgpu::Texture, base: Base) {
        let all = [0.0, 0.0, SIDE as f32, SIDE as f32];
        let quad = |rect, color| crate::color::quad(rect, color, all);
        let ui = [
            quad([4.0, 40.0, 24.0, 60.0], [1.0; 4]),
            quad([40.0, 4.0, 60.0, 24.0], [0.0, 0.0, 0.0, 0.5]),
        ];
        let overlay = [quad([14.0, 40.0, 24.0, 60.0], [1.0, 0.0, 0.0, 1.0])];
        let layers = layered(&ui, &[], &overlay, &[]);
        paint_layers(
            device,
            queue,
            frame,
            base,
            &mut Atlas::<u8>::default(),
            &layers,
        );
    }

    fn paint_layers<K: Copy + Eq + Hash>(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &wgpu::Texture,
        base: Base,
        atlas: &mut Atlas<K>,
        layers: &[Layer],
    ) {
        let mut painter = Painter::new(device, FORMAT);
        painter.resize(queue, SIDE, SIDE);
        painter.sync_atlas(device, queue, atlas);
        let view = frame.create_view(&Default::default());
        queue.submit([painter.paint(device, queue, &view, base, layers)]);
    }

    /// A device of this machine's GPU. Without one the test that asks is skipped, and says so.
    fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        use std::io::Write;
        // Straight to stderr: the test harness hides the output of `eprintln!` in a passing test.
        let report = |line: String| writeln!(std::io::stderr(), "gpu composition: {line}").unwrap();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = match pollster::block_on(instance.request_adapter(&Default::default())) {
            Ok(adapter) => adapter,
            Err(error) => {
                report(format!("SKIPPED, no adapter: {error}"));
                return None;
            }
        };
        let info = adapter.get_info();
        report(format!("on {} ({:?})", info.name, info.backend));
        Some(pollster::block_on(adapter.request_device(&Default::default())).unwrap())
    }

    fn scene_base<'a>() -> Base<'a> {
        Base::Underlay(Box::new(|device, _, encoder, view, size, format| {
            assert_eq!((size, format), ((SIDE, SIDE), FORMAT));
            scene(device, encoder, view, format);
        }))
    }

    /// Needs no GPU: the no-op device validates every pass but draws nothing.
    #[test]
    fn the_ui_pass_loads_what_an_underlay_recorded_and_clears_without_one() {
        let (device, queue) = wgpu::Device::noop(&Default::default());
        let frame = target(&device, FORMAT, 1);
        let view = frame.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut ran = 0;
        let base = Base::Underlay(Box::new(|_, _, _, _, _, _| ran += 1));
        let load = base.record(&device, &queue, &mut encoder, &view);
        assert_eq!((load, ran), (wgpu::LoadOp::Load, 1));
        let load = Base::Clear([0.0, 0.0, 1.0, 1.0]).record(&device, &queue, &mut encoder, &view);
        assert_eq!(load, wgpu::LoadOp::Clear(BLUE));
        paint(&device, &queue, &frame, scene_base());
    }

    #[test]
    fn ui_quads_compose_over_an_msaa_depth_underlay_on_a_gpu() {
        let Some((device, queue)) = gpu() else {
            return;
        };
        let frame = target(&device, FORMAT, 1);

        paint(&device, &queue, &frame, scene_base());
        let at = pixels(&device, &queue, &frame);
        assert_eq!(at(60, 32), [0, 0, 255, 255], "the underlay's clear color");
        assert_eq!(at(4, 32), [0, 255, 0, 255], "the nearer triangle wins");
        let edge = at(32, 32);
        assert!((1..255).contains(&edge[1]), "4x MSAA edge: {edge:?}");
        assert_eq!(at(8, 50), [255; 4], "an opaque UI quad covers the triangle");
        assert_eq!(at(20, 50), [255, 0, 0, 255], "the overlay covers the UI");
        let [r, g, b, _] = at(50, 14);
        assert!(r == 0 && g == 0 && b.abs_diff(128) <= 1, "UI blends: {b}");

        // The path of `render`: nothing of the last frame is left.
        paint(&device, &queue, &frame, Base::Clear([0.0, 0.0, 1.0, 1.0]));
        assert_eq!(pixels(&device, &queue, &frame)(4, 32), [0, 0, 255, 255]);
    }

    /// The layers of the two tests below: a quad and a sprite in each of 0, 1 and 3, every layer
    /// 8 px to the right of the one before it, and the sprites in the lower half.
    fn stacked(device: &wgpu::Device, queue: &wgpu::Queue, frame: &wgpu::Texture) {
        use crate::atlas::{Raster, SpriteKey};
        let all = [0.0, 0.0, SIDE as f32, SIDE as f32];
        let (mut text, mut atlas) = (crate::text::TextSystem::default(), Atlas::default());
        let mut quads = vec![Vec::new(); 4];
        // The upper layers are queued first: the order of drawing is that of the layers.
        for layer in [3, 1, 0u8] {
            let (x, level) = (f32::from(layer) * 8.0, f32::from(layer) / 3.0);
            let rect = [x, 0.0, x + 32.0, SIDE as f32];
            quads[usize::from(layer)].push(crate::color::quad(rect, [1.0, level, 0.0, 1.0], all));
            let (key, tint) = (SpriteKey { id: 1, size_px: 32 }, [0.0, level, 1.0, 1.0]);
            text.queue_sprite(layer, key, [x, 32.0], tint, all, || Raster {
                width: 32,
                height: 32,
                left: 0,
                top: 0,
                is_color: false,
                data: vec![255; 32 * 32],
            });
        }
        let glyphs = text.resolve_layers(&mut atlas);
        let layers: Vec<Layer> = quads
            .iter()
            .zip(&glyphs)
            .map(|(quads, glyphs)| Layer { quads, glyphs })
            .collect();
        let clear = Base::Clear([0.0; 4]);
        paint_layers(device, queue, frame, clear, &mut atlas, &layers);
    }

    #[test]
    fn layers_with_an_empty_one_between_them_make_a_valid_pass() {
        let (device, queue) = wgpu::Device::noop(&Default::default());
        stacked(&device, &queue, &target(&device, FORMAT, 1));
    }

    #[test]
    fn a_layer_covers_the_quads_and_the_glyphs_of_those_before_it_on_a_gpu() {
        let Some((device, queue)) = gpu() else {
            return;
        };
        let frame = target(&device, FORMAT, 1);
        stacked(&device, &queue, &frame);
        let at = pixels(&device, &queue, &frame);
        for (x, green) in [(4, 0), (12, 85), (28, 255), (52, 255)] {
            assert_eq!(at(x, 16), [255, green, 0, 255], "the quad at {x}");
            assert_eq!(at(x, 48), [0, green, 255, 255], "the sprite at {x}");
        }
        assert_eq!(at(60, 16), [0; 4]);
    }

    #[test]
    fn the_edge_of_a_quad_is_covered_once_with_and_without_a_border_on_a_gpu() {
        let Some((device, queue)) = gpu() else {
            return;
        };
        let frame = target(&device, FORMAT, 1);
        let all = [0.0, 0.0, SIDE as f32, SIDE as f32];
        // Its left edge goes through the middle of the pixels at x = 10.
        let fill = QuadInstance {
            corner_radii: [6.0; 4],
            ..crate::color::quad([10.5, 8.0, 50.5, 56.0], [1.0; 4], all)
        };
        let bordered = QuadInstance {
            border_widths: [2.0; 4],
            border_rgba: [1.0, 0.0, 0.0, 1.0],
            ..fill
        };
        let shadow = QuadInstance {
            shadow_blur: 4.0,
            ..fill
        };
        // The pixels at x = 10 and at x = 12, where the inner edge of the border is.
        for (quad, edge, inside) in [
            (fill, [128; 4], [255; 4]),
            (bordered, [128, 0, 0, 128], [255, 128, 128, 255]),
            // smoothstep of 0 and of 2 px inside, from -4 to 4.
            (shadow, [128; 4], [215; 4]),
        ] {
            let layers = [Layer {
                quads: &[quad],
                glyphs: &[],
            }];
            let (clear, mut atlas) = (Base::Clear([0.0; 4]), Atlas::<u8>::default());
            paint_layers(&device, &queue, &frame, clear, &mut atlas, &layers);
            let at = pixels(&device, &queue, &frame);
            for (x, expected) in [(10, edge), (12, inside)] {
                let got = at(x, 32);
                let close = got.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 1);
                assert!(close, "x = {x}: {got:?}, not {expected:?}");
            }
        }
    }

    #[test]
    fn a_machine_without_a_gpu_is_told_what_to_install() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::empty(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let error = pollster::block_on(instance.request_adapter(&Default::default())).unwrap_err();
        let text = GpuError::Adapter(error).to_string();
        assert!(
            text.starts_with("no GPU can draw to this window: "),
            "{text}"
        );
        let api = ["DirectX 12", "Metal", "Vulkan"];
        assert!(api.iter().any(|api| text.contains(api)), "{text}");
    }

    fn pixels(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &wgpu::Texture,
    ) -> impl Fn(u32, u32) -> [u8; 4] {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SIDE * SIDE * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            frame.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIDE * 4),
                    rows_per_image: None,
                },
            },
            frame.size(),
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = buffer.slice(..).get_mapped_range().unwrap().to_vec();
        move |x, y| {
            let at = ((y * SIDE + x) * 4) as usize;
            bytes[at..at + 4].try_into().unwrap()
        }
    }
}
