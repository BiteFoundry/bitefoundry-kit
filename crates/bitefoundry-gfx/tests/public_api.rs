//! The API an app builds its frame on, by its public paths. A change of `Gpu::render_with_underlay`
//! that would break a caller does not compile here.

use std::hash::Hash;

use bitefoundry_gfx::Gpu;
use bitefoundry_gfx::atlas::Atlas;
use bitefoundry_gfx::gpu::{Frame, GlyphInstance, QuadInstance};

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
