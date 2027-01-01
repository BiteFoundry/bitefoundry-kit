//! The API an app builds its frame on, by its public paths. A change of `Gpu::render_with_underlay`
//! that would break a caller does not compile here.

use std::hash::Hash;
use std::sync::Arc;

use bitefoundry_gfx::Gpu;
use bitefoundry_gfx::atlas::{Atlas, AtlasKey, Raster, SpriteKey};
use bitefoundry_gfx::gpu::{Frame, GlyphInstance, GpuError, Layer, QuadInstance};
use bitefoundry_gfx::text::TextSystem;

fn draw<K, F>(
    gpu: &mut Gpu,
    atlas: &mut Atlas<K>,
    quads: &[QuadInstance],
    glyphs: &[GlyphInstance],
    overlay_quads: &[QuadInstance],
    overlay_glyphs: &[GlyphInstance],
    underlay: F,
) -> Frame
where
    K: Copy + Eq + Hash,
    F: FnOnce(
        &wgpu::Device,
        &wgpu::Queue,
        &mut wgpu::CommandEncoder,
        &wgpu::TextureView,
        (u32, u32),
        wgpu::TextureFormat,
    ),
{
    Gpu::render_with_underlay(
        gpu,
        atlas,
        quads,
        glyphs,
        overlay_quads,
        overlay_glyphs,
        underlay,
    )
}

/// Compiling is the test: a `Gpu` needs a window, so nothing is drawn.
#[test]
fn render_with_underlay_keeps_its_documented_signature() {
    type Underlay = fn(
        &wgpu::Device,
        &wgpu::Queue,
        &mut wgpu::CommandEncoder,
        &wgpu::TextureView,
        (u32, u32),
        wgpu::TextureFormat,
    );
    let _ = draw::<u64, Underlay>;
}

#[test]
fn a_gpu_that_cannot_be_set_up_is_an_error_to_show() {
    let _: fn(Arc<winit::window::Window>) -> Result<Gpu, GpuError> = Gpu::new;
    let error: Box<dyn std::error::Error> = Box::new(GpuError::Format);
    let text = error.to_string();
    assert!(text.starts_with("the GPU has no usable window color format; "));
}

/// How an app draws icons and text in layers.
#[test]
fn the_layers_of_a_text_system_are_those_of_a_frame() {
    fn draw(gpu: &mut Gpu, atlas: &mut Atlas<AtlasKey>, layers: &[Layer]) -> Frame {
        gpu.render_layers(atlas, [0.0; 4], layers)
    }
    let _ = draw;

    let mut text = TextSystem::with_fonts(&[], None, None);
    let mut atlas = Atlas::default();
    let key = SpriteKey { id: 7, size_px: 1 };
    let clip = [0.0, 0.0, 9.0, 9.0];
    text.queue_sprite(2, key, [3.0, 4.0], [1.0; 4], clip, || Raster {
        width: 1,
        height: 1,
        left: 0,
        top: 0,
        is_color: false,
        data: vec![255],
    });
    let glyphs = text.resolve_layers(&mut atlas);
    assert_eq!(glyphs.iter().map(Vec::len).collect::<Vec<_>>(), [0, 0, 1]);
    assert!(atlas.get(AtlasKey::Sprite(key)).is_some());
}
