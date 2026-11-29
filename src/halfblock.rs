//! Aspect-ratio sizing calculators, alpha blending, and Truecolor Unicode Half-Block (`▀`) rendering.

use std::fmt::Write as _;

use image::{Rgba, RgbaImage};
use ratatui_core::{
    style::{Color, Style},
    text::{Line, Span},
};

use crate::protocol::{
    compute_sixel_safe_pixel_height, FitBox, TerminalImageProtocol, MAX_HALFBLOCK_COLS,
    MAX_HALFBLOCK_SUBROWS, MAX_RENDER_PX_H, MAX_RENDER_PX_W, MAX_SIXEL_PIXELS,
};

/// Computes target `(cols, subrows)` dimensions for Truecolor Unicode Half-Block (`▀`) rendering
/// while compensating for the terminal's physical `cell_px` aspect ratio.
pub fn compute_halfblock_dims(
    width_px: u32,
    height_px: u32,
    fit: FitBox,
    cell_px: (u16, u16),
) -> (u32, u32) {
    let view_cols = fit.view_cols.max(4);
    let view_rows = fit.view_rows.max(2);
    let zoom_pct = fit.zoom_pct.clamp(25, 300);

    let subpx_aspect = (cell_px.1.max(1) as f64) / (2.0 * cell_px.0.max(1) as f64);
    let eff_src_w = width_px as f64;
    let eff_src_h = (height_px as f64 / subpx_aspect).max(1.0);

    let vp_sub_w = view_cols as f64;
    let vp_sub_h = (view_rows as u32 * 2) as f64;

    let is_tall_scrollable =
        fit.scrollable && height_px > width_px && eff_src_h * vp_sub_w > eff_src_w * vp_sub_h * 1.5;

    let base_scale = if is_tall_scrollable {
        (vp_sub_w / eff_src_w).min(1.0)
    } else {
        (vp_sub_w / eff_src_w).min(vp_sub_h / eff_src_h).min(1.0)
    };
    let mut scale = base_scale * (zoom_pct as f64 / 100.0);

    let (max_sub_w, max_sub_h) = if !is_tall_scrollable && zoom_pct <= 100 {
        (view_cols as u32, (view_rows as u32) * 2)
    } else {
        (MAX_HALFBLOCK_COLS, MAX_HALFBLOCK_SUBROWS)
    };
    scale = scale
        .min(max_sub_w as f64 / eff_src_w)
        .min(max_sub_h as f64 / eff_src_h);

    let target_w = ((eff_src_w * scale).round() as u32).clamp(1, max_sub_w);
    let mut target_h = ((eff_src_h * scale).round() as u32).clamp(2, max_sub_h);
    if target_h & 1 != 0 {
        if target_h < max_sub_h {
            target_h += 1;
        } else {
            target_h = target_h.saturating_sub(1).max(2);
        }
    }
    (target_w, target_h)
}

/// Computes target `(pixel_w, pixel_h, occ_cols, occ_rows)` for a pixel graphics protocol
/// (`Kitty`, `ITerm2`, `Sixel`) respecting viewport sizing, zoom, tall-image scrolling, and Sixel 6px bands.
pub fn compute_pixel_fit_for_protocol(
    width_px: u32,
    height_px: u32,
    fit: FitBox,
    cell_px: (u16, u16),
    protocol: TerminalImageProtocol,
) -> (u32, u32, u16, u16) {
    let cell_w = cell_px.0.max(1) as u32;
    let cell_h = cell_px.1.max(1) as u32;
    let view_cols = fit.view_cols.max(4);
    let view_rows = if protocol == TerminalImageProtocol::Sixel {
        fit.view_rows.max(1)
    } else {
        fit.view_rows.max(2)
    };
    let zoom_pct = fit.zoom_pct.clamp(25, 300);

    let vp_w = (view_cols as u32).saturating_mul(cell_w);
    let raw_vp_h = (view_rows as u32).saturating_mul(cell_h);
    let vp_h = if protocol == TerminalImageProtocol::Sixel && !fit.scrollable {
        let safe_h = compute_sixel_safe_pixel_height(view_rows, cell_px.1.max(1));
        if safe_h >= 6 {
            safe_h.min(raw_vp_h)
        } else {
            raw_vp_h
        }
    } else {
        raw_vp_h
    };

    let is_tall_scrollable = fit.scrollable
        && height_px > width_px
        && (height_px as u64).saturating_mul(vp_w as u64)
            > (width_px as u64)
                .saturating_mul(vp_h as u64)
                .saturating_mul(3)
                / 2;

    let base_scale = if is_tall_scrollable {
        (vp_w as f64 / width_px as f64).min(1.0)
    } else {
        (vp_w as f64 / width_px as f64)
            .min(vp_h as f64 / height_px as f64)
            .min(1.0)
    };

    let mut scale = base_scale * (zoom_pct as f64 / 100.0);

    // Proportional memory ceiling preserving aspect ratio
    scale = scale
        .min(MAX_RENDER_PX_W as f64 / width_px as f64)
        .min(MAX_RENDER_PX_H as f64 / height_px as f64);

    if protocol == TerminalImageProtocol::Sixel {
        let est_px = (width_px as f64 * scale).max(1.0) * (height_px as f64 * scale).max(1.0);
        if est_px > MAX_SIXEL_PIXELS as f64 {
            scale *= (MAX_SIXEL_PIXELS as f64 / est_px).sqrt();
        }
    }

    let mut target_px_w = ((width_px as f64 * scale).round() as u32).clamp(1, MAX_RENDER_PX_W);
    let mut target_px_h = ((height_px as f64 * scale).round() as u32).clamp(1, MAX_RENDER_PX_H);

    // Ensure non-overflowing Sixel placements respect the 6px vertical band ceiling so they never spill a row.
    if protocol == TerminalImageProtocol::Sixel
        && (!fit.scrollable || (zoom_pct <= 100 && !is_tall_scrollable))
    {
        let safe_h = compute_sixel_safe_pixel_height(view_rows, cell_px.1.max(1));
        if safe_h >= 6 && target_px_h > safe_h {
            let adj = safe_h as f64 / target_px_h as f64;
            target_px_h = safe_h;
            target_px_w = ((target_px_w as f64 * adj).round() as u32).max(1);
        }
    }

    let occ_cols = target_px_w.div_ceil(cell_w).clamp(1, u16::MAX as u32) as u16;
    let occ_rows = if protocol == TerminalImageProtocol::Sixel {
        let band_px_h = target_px_h.div_ceil(6) * 6;
        band_px_h.div_ceil(cell_h).clamp(1, u16::MAX as u32) as u16
    } else {
        target_px_h.div_ceil(cell_h).clamp(1, u16::MAX as u32) as u16
    };

    (target_px_w, target_px_h, occ_cols, occ_rows)
}

#[inline(always)]
pub(crate) fn blend_channel(fg: u8, bg: u8, a: u32) -> u8 {
    let inv = 255 - a;
    let v = fg as u32 * a + bg as u32 * inv + 128;
    ((v + (v >> 8)) >> 8) as u8
}

#[inline(always)]
pub(crate) fn blend_over_bg(px: Rgba<u8>, bg: (u8, u8, u8)) -> (u8, u8, u8) {
    let a = px[3] as u32;
    (
        blend_channel(px[0], bg.0, a),
        blend_channel(px[1], bg.1, a),
        blend_channel(px[2], bg.2, a),
    )
}

pub(crate) fn blend_over_bg_inplace(flat_rgba: &mut [u8], bg: (u8, u8, u8)) {
    for px in flat_rgba.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        px[0] = blend_channel(px[0], bg.0, a);
        px[1] = blend_channel(px[1], bg.1, a);
        px[2] = blend_channel(px[2], bg.2, a);
        px[3] = 255;
    }
}

pub(crate) fn render_rgba_to_halfblock_lines(
    resized: &RgbaImage,
    bg_rgb: (u8, u8, u8),
) -> Vec<Line<'static>> {
    let (target_w, target_h) = resized.dimensions();
    let mut lines = Vec::with_capacity((target_h / 2) as usize);

    type RgbPair = ((u8, u8, u8), (u8, u8, u8));

    for y in (0..target_h).step_by(2) {
        let mut spans: Vec<Span<'static>> = Vec::new();
        let mut current_pair: Option<RgbPair> = None;
        let mut run = String::new();

        for x in 0..target_w {
            let top = blend_over_bg(*resized.get_pixel(x, y), bg_rgb);
            let bot = blend_over_bg(*resized.get_pixel(x, y + 1), bg_rgb);
            let pair = (top, bot);

            if current_pair == Some(pair) {
                run.push('▀');
            } else {
                if let Some((prev_top, prev_bot)) = current_pair {
                    spans.push(Span::styled(
                        std::mem::take(&mut run),
                        Style::default()
                            .fg(Color::Rgb(prev_top.0, prev_top.1, prev_top.2))
                            .bg(Color::Rgb(prev_bot.0, prev_bot.1, prev_bot.2)),
                    ));
                }
                current_pair = Some(pair);
                run.push('▀');
            }
        }

        if let Some((prev_top, prev_bot)) = current_pair {
            spans.push(Span::styled(
                run,
                Style::default()
                    .fg(Color::Rgb(prev_top.0, prev_top.1, prev_top.2))
                    .bg(Color::Rgb(prev_bot.0, prev_bot.1, prev_bot.2)),
            ));
        }

        lines.push(Line::from(spans));
    }

    lines
}

pub(crate) fn halfblock_lines_to_ansi(lines: &[Line<'static>], cols: u16, rows: u16) -> String {
    let mut out = String::with_capacity((cols as usize).saturating_mul(rows as usize) * 8);
    for line in lines {
        let mut prev_fg: Option<(u8, u8, u8)> = None;
        let mut prev_bg: Option<(u8, u8, u8)> = None;
        for span in &line.spans {
            let fg = match span.style.fg {
                Some(Color::Rgb(r, g, b)) => (r, g, b),
                _ => (255, 255, 255),
            };
            let bg = match span.style.bg {
                Some(Color::Rgb(r, g, b)) => (r, g, b),
                _ => (0, 0, 0),
            };
            if prev_fg != Some(fg) {
                let _ = write!(out, "\x1b[38;2;{};{};{}m", fg.0, fg.1, fg.2);
                prev_fg = Some(fg);
            }
            if prev_bg != Some(bg) {
                let _ = write!(out, "\x1b[48;2;{};{};{}m", bg.0, bg.1, bg.2);
                prev_bg = Some(bg);
            }
            out.push_str(&span.content);
        }
        out.push_str("\x1b[0m\n");
    }
    out
}
