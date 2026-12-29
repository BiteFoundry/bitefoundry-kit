//! wgpu 31 device/surface setup and the two instanced draws (SDF quads, dual-atlas glyphs).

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
    pub fn new(window: Arc<Window>) -> Self {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance
            .create_surface(window.clone())
            .expect("create wgpu surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .expect("no GPU adapter can present to this window");
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))
            .expect("request wgpu device");

        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width, size.height)
            .expect("surface is not supported by the adapter");
        // Colors, glyph coverage and color-emoji texels are all blended in the display encoding,
        // so the target must not apply an sRGB transfer on write.
        let formats = surface.get_capabilities(&adapter).formats;
        config.format = formats
            .into_iter()
            .find(|f| !f.has_srgb_suffix())
            .expect("surface offers no non-sRGB format");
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
        gpu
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
        self.draw(
            atlas,
            Base::Clear(clear),
            [quads, overlay_quads],
            [glyphs, overlay_glyphs],
        )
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
            [quads, overlay_quads],
            [glyphs, overlay_glyphs],
        )
    }

    fn draw<K: Copy + Eq + Hash>(
        &mut self,
        atlas: &mut Atlas<K>,
        base: Base,
        quads: [&[QuadInstance]; 2],
        glyphs: [&[GlyphInstance]; 2],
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
            .paint(&self.device, &self.queue, &view, base, quads, glyphs);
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

    /// One frame's commands: `base`, then the UI pass over it with the main and overlay layers.
    fn paint(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: &wgpu::TextureView,
        base: Base,
        [quads, overlay_quads]: [&[QuadInstance]; 2],
        [glyphs, overlay_glyphs]: [&[GlyphInstance]; 2],
    ) -> wgpu::CommandBuffer {
        upload(
            device,
            queue,
            &mut self.quad_buffer,
            [
                bytemuck::cast_slice(quads),
                bytemuck::cast_slice(overlay_quads),
            ],
        );
        upload(
            device,
            queue,
            &mut self.glyph_buffer,
            [
                bytemuck::cast_slice(glyphs),
                bytemuck::cast_slice(overlay_glyphs),
            ],
        );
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
        let counts = [quads, overlay_quads].map(<[QuadInstance]>::len);
        let layers = layers(counts, [glyphs.len(), overlay_glyphs.len()]);
        for (quads, glyphs) in layers.into_iter().flatten() {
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

/// The instances one layer draws: its quads and its glyphs.
type Layer = (Range<u32>, Range<u32>);

/// The main layer and the overlay layer: the overlay's instances follow the main ones in both
/// buffers. Without an overlay there is one layer, and the frame is drawn as `render` always
/// drew it.
fn layers(quads: [usize; 2], glyphs: [usize; 2]) -> [Option<Layer>; 2] {
    let [quads, glyphs] = [quads, glyphs].map(|[main, overlay]| [main as u32, overlay as u32]);
    let overlay = (
        quads[0]..quads[0] + quads[1],
        glyphs[0]..glyphs[0] + glyphs[1],
    );
    let shown = quads[1] + glyphs[1] > 0;
    [Some((0..quads[0], 0..glyphs[0])), shown.then_some(overlay)]
}

/// Writes this frame's instances, the main layer's and then the overlay's, growing the buffer
/// when the frame outgrows it.
fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    buffer: &mut wgpu::Buffer,
    bytes: [&[u8]; 2],
) {
    let len = (bytes[0].len() + bytes[1].len()) as u64;
    if buffer.size() < len {
        *buffer = instance_buffer(device, len.next_power_of_two());
    }
    queue.write_buffer(buffer, 0, bytes[0]);
    if !bytes[1].is_empty() {
        queue.write_buffer(buffer, bytes[0].len() as u64, bytes[1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overlay_layer_is_drawn_after_the_main_one_from_the_instances_that_follow_it() {
        // `render` has no overlay: one layer, the whole of both buffers.
        assert_eq!(layers([7, 0], [40, 0]), [Some((0..7, 0..40)), None]);
        // An overlay of quads alone (a sheet with no text yet) is still a layer of its own.
        assert_eq!(
            layers([7, 2], [40, 0]),
            [Some((0..7, 0..40)), Some((7..9, 40..40))]
        );
        assert_eq!(
            layers([0, 3], [0, 12]),
            [Some((0..0, 0..0)), Some((0..3, 0..12))]
        );
        // The second write of a buffer starts where the first ended: on a whole instance, which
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
        let mut painter = Painter::new(device, FORMAT);
        painter.resize(queue, SIDE, SIDE);
        painter.sync_atlas(device, queue, &mut Atlas::<u8>::default());
        let all = [0.0, 0.0, SIDE as f32, SIDE as f32];
        let quad = |rect, color| crate::color::quad(rect, color, all);
        let ui = [
            quad([4.0, 40.0, 24.0, 60.0], [1.0; 4]),
            quad([40.0, 4.0, 60.0, 24.0], [0.0, 0.0, 0.0, 0.5]),
        ];
        let overlay = [quad([14.0, 40.0, 24.0, 60.0], [1.0, 0.0, 0.0, 1.0])];
        let view = frame.create_view(&Default::default());
        let (quads, glyphs) = ([&ui[..], &overlay[..]], [&[][..]; 2]);
        queue.submit([painter.paint(device, queue, &view, base, quads, glyphs)]);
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
        use std::io::Write;
        // Straight to stderr: the test harness hides the output of `eprintln!` in a passing test.
        let report = |line: String| writeln!(std::io::stderr(), "gpu composition: {line}").unwrap();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = match pollster::block_on(instance.request_adapter(&Default::default())) {
            Ok(adapter) => adapter,
            Err(error) => return report(format!("SKIPPED, no adapter: {error}")),
        };
        let info = adapter.get_info();
        report(format!("on {} ({:?})", info.name, info.backend));
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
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
