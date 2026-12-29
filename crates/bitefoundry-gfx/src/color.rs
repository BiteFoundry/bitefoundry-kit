//! Rects, colors and the plain filled quad every view draws with.

use crate::gpu::QuadInstance;

/// x0, y0, x1, y1 in physical px.
pub type Rect = [f32; 4];
pub type Rgba = [f32; 4];

pub fn quad(rect: Rect, bg_rgba: Rgba, clip_rect: Rect) -> QuadInstance {
    QuadInstance {
        bounds: [rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]],
        bg_rgba,
        clip_rect,
        ..Default::default()
    }
}
