//! High-level image decoding, protocol rendering, viewport-cropped scrolling, and CLI stdout output.

use std::borrow::Cow;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use image::{imageops::FilterType, DynamicImage, ImageFormat};
use ratatui_core::text::{Line, Span};

use crate::halfblock::{
    blend_over_bg_inplace, compute_halfblock_dims, compute_pixel_fit_for_protocol,
    halfblock_lines_to_ansi, render_rgba_to_halfblock_lines,
};
use crate::kitty::{
    choose_kitty_fit_axis, encode_iterm2_stdout_payload, encode_iterm2_tui_payload,
    encode_kitty_stdout_payload, encode_kitty_tui_payload, encode_png, fit_within_max_bounds,
};
use crate::probe::detect_graphics_caps;
use crate::protocol::{
    compute_sixel_safe_pixel_height, FitBox, ImageProtocolPreference, TerminalGraphicsCaps,
    TerminalGraphicsProtocol, TerminalImageProtocol, DEFAULT_PREVIEW_BG_RGB, MAX_ITERM2_RAW_BYTES,
    MAX_RENDER_PX_H, MAX_RENDER_PX_W,
};
use crate::sixel::{encode_sixel_indexed_slice, quantize_rgba_to_256};
use crate::sniff::{looks_like_svg_bytes, rasterize_svg_png, reject_html_bytes};

#[derive(Debug, Clone)]
pub(crate) enum PixelScrollBacking {
    SixelIndexed {
        width: u32,
        height: u32,
        cell_px: (u16, u16),
        palette: Vec<(u8, u8, u8)>,
        indexed: Arc<Vec<u8>>,
    },
    Source {
        image: Arc<DynamicImage>,
        target_px_w: u32,
        target_px_h: u32,
        cell_px: (u16, u16),
    },
}

impl PixelScrollBacking {
    fn approx_heap_bytes(&self) -> usize {
        match self {
            Self::SixelIndexed {
                palette, indexed, ..
            } => palette.capacity() * std::mem::size_of::<(u8, u8, u8)>() + indexed.capacity(),
            Self::Source { image, .. } => {
                let pixels = (image.width() as usize).saturating_mul(image.height() as usize);
                pixels.saturating_mul(image.color().bytes_per_pixel() as usize)
            }
        }
    }
}

/// Decoded and protocol-rendered terminal image ready for `ratatui` or direct pixel emission.
#[derive(Debug, Clone)]
pub struct RenderedTerminalImage {
    pub width_px: u32,
    pub height_px: u32,
    pub cols: u16,
    pub rows: u16,
    pub format_label: String,
    pub protocol: TerminalImageProtocol,
    pub lines: Vec<Line<'static>>,
    /// Pre-encoded escape sequence payload when `protocol.is_pixel()` is true (positioned by caller in TUI).
    pub pixel_payload: Option<Arc<str>>,
    /// Optional scrollable pixel backing used to generate viewport-cropped slices on scroll.
    pub(crate) scroll_backing: Option<PixelScrollBacking>,
}

impl RenderedTerminalImage {
    /// Returns `true` when this rendered image retains scroll backing data for viewport cropping.
    pub fn has_scroll_backing(&self) -> bool {
        self.scroll_backing.is_some()
    }

    /// Approximate heap footprint of this rendered terminal image in bytes.
    pub fn approx_heap_bytes(&self) -> usize {
        let mut total = std::mem::size_of::<Self>()
            + self.format_label.capacity()
            + self.lines.capacity() * std::mem::size_of::<Line<'static>>()
            + self.pixel_payload.as_deref().map_or(0, str::len)
            + self
                .scroll_backing
                .as_ref()
                .map_or(0, PixelScrollBacking::approx_heap_bytes);
        for line in &self.lines {
            total += line.spans.capacity() * std::mem::size_of::<Span<'static>>();
            for span in &line.spans {
                total += span.content.len();
            }
        }
        total
    }

    fn can_emit_full_payload_without_crop(
        &self,
        scroll_x: u16,
        scroll_y: u16,
        view_cols: u16,
        view_rows: u16,
    ) -> bool {
        if scroll_x != 0 || scroll_y != 0 || self.cols > view_cols || self.rows > view_rows {
            return false;
        }
        // For Sixel, ensure the pre-encoded full payload's 6px bands also fit inside `view_rows * cell_h`.
        if let Some(PixelScrollBacking::SixelIndexed {
            height, cell_px, ..
        }) = &self.scroll_backing
        {
            let max_h = (view_rows as u32).saturating_mul(cell_px.1.max(1) as u32);
            if height.div_ceil(6).saturating_mul(6) > max_h {
                return false;
            }
        }
        true
    }

    /// Computes the `(draw_cols, draw_rows)` cell dimensions of a viewport-cropped pixel graphic
    /// in O(1) without performing any image cropping, PNG encoding, or Sixel encoding.
    pub fn viewport_pixel_dims(
        &self,
        scroll_x: u16,
        scroll_y: u16,
        view_cols: u16,
        view_rows: u16,
    ) -> Option<(u16, u16)> {
        if !self.protocol.is_pixel() || view_cols == 0 || view_rows == 0 {
            return None;
        }
        if self.can_emit_full_payload_without_crop(scroll_x, scroll_y, view_cols, view_rows) {
            self.pixel_payload.as_ref()?;
            return Some((self.cols, self.rows));
        }

        let backing = self.scroll_backing.as_ref()?;
        match backing {
            PixelScrollBacking::SixelIndexed {
                width,
                height,
                cell_px,
                ..
            } => {
                let cell_w = cell_px.0.max(1) as u32;
                let cell_h = cell_px.1.max(1) as u32;
                let x0 = (scroll_x as u32).saturating_mul(cell_w);
                let y0 = (scroll_y as u32).saturating_mul(cell_h);
                if x0 >= *width || y0 >= *height {
                    return None;
                }
                let max_w = (view_cols as u32).saturating_mul(cell_w);
                let max_h = (view_rows as u32).saturating_mul(cell_h);
                let crop_w = (*width - x0).min(max_w);
                let mut crop_h = (*height - y0).min(max_h);
                let safe_h = compute_sixel_safe_pixel_height(view_rows, cell_px.1.max(1));
                if safe_h >= 6 && crop_h.div_ceil(6) * 6 > max_h {
                    crop_h = safe_h;
                }
                if crop_w == 0 || crop_h == 0 {
                    return None;
                }
                let draw_cols = crop_w.div_ceil(cell_w).clamp(1, view_cols as u32) as u16;
                let draw_rows = (crop_h.div_ceil(6) * 6)
                    .div_ceil(cell_h)
                    .clamp(1, view_rows as u32) as u16;
                Some((draw_cols, draw_rows))
            }
            PixelScrollBacking::Source {
                image,
                target_px_w,
                target_px_h,
                cell_px,
            } => {
                if image.width() == 0 || image.height() == 0 {
                    return None;
                }
                let cell_w = cell_px.0.max(1) as u32;
                let cell_h = cell_px.1.max(1) as u32;
                let x0 = (scroll_x as u32).saturating_mul(cell_w);
                let y0 = (scroll_y as u32).saturating_mul(cell_h);
                if x0 >= *target_px_w || y0 >= *target_px_h {
                    return None;
                }
                let max_w = (view_cols as u32).saturating_mul(cell_w);
                let max_h = (view_rows as u32).saturating_mul(cell_h);
                let crop_w = (*target_px_w - x0).min(max_w);
                let crop_h = (*target_px_h - y0).min(max_h);
                if crop_w == 0 || crop_h == 0 {
                    return None;
                }
                let draw_cols = crop_w.div_ceil(cell_w).clamp(1, view_cols as u32) as u16;
                let draw_rows = crop_h.div_ceil(cell_h).clamp(1, view_rows as u32) as u16;
                Some((draw_cols, draw_rows))
            }
        }
    }

    /// Alias for [`RenderedTerminalImage::viewport_pixel_dims`].
    pub fn viewport_cell_dims(
        &self,
        scroll_x: u16,
        scroll_y: u16,
        view_cols: u16,
        view_rows: u16,
    ) -> Option<(u16, u16)> {
        self.viewport_pixel_dims(scroll_x, scroll_y, view_cols, view_rows)
    }

    /// Returns a viewport-cropped pixel protocol payload `(payload, draw_cols, draw_rows)` guaranteed
    /// to fit within `(view_cols, view_rows)` cells starting at cell offset `(scroll_x, scroll_y)`.
    ///
    /// An uncropped viewport shares [`Self::pixel_payload`] (an `Arc` clone, no copy).
    pub fn viewport_pixel_payload(
        &self,
        scroll_x: u16,
        scroll_y: u16,
        view_cols: u16,
        view_rows: u16,
    ) -> Option<(Arc<str>, u16, u16)> {
        let (payload, cols, rows) =
            self.viewport_pixel_payload_cow(scroll_x, scroll_y, view_cols, view_rows)?;
        let payload = match payload {
            Cow::Borrowed(_) => Arc::clone(self.pixel_payload.as_ref()?),
            Cow::Owned(cropped) => Arc::from(cropped),
        };
        Some((payload, cols, rows))
    }

    /// Like [`Self::viewport_pixel_payload`], but borrows [`Self::pixel_payload`] when no crop is
    /// needed and returns an owned payload only for a cropped viewport.
    pub fn viewport_pixel_payload_cow(
        &self,
        scroll_x: u16,
        scroll_y: u16,
        view_cols: u16,
        view_rows: u16,
    ) -> Option<(Cow<'_, str>, u16, u16)> {
        if !self.protocol.is_pixel() || view_cols == 0 || view_rows == 0 {
            return None;
        }
        if self.can_emit_full_payload_without_crop(scroll_x, scroll_y, view_cols, view_rows) {
            let payload = self.pixel_payload.as_deref()?;
            return Some((Cow::Borrowed(payload), self.cols, self.rows));
        }

        let backing = self.scroll_backing.as_ref()?;
        match backing {
            PixelScrollBacking::SixelIndexed {
                width,
                height,
                cell_px,
                palette,
                indexed,
            } => {
                let cell_w = cell_px.0.max(1) as u32;
                let cell_h = cell_px.1.max(1) as u32;
                let x0 = (scroll_x as u32).saturating_mul(cell_w);
                let y0 = (scroll_y as u32).saturating_mul(cell_h);
                if x0 >= *width || y0 >= *height {
                    return None;
                }
                let max_w = (view_cols as u32).saturating_mul(cell_w);
                let max_h = (view_rows as u32).saturating_mul(cell_h);
                let crop_w = (*width - x0).min(max_w);
                let mut crop_h = (*height - y0).min(max_h);
                // Sixel emits 6-pixel vertical bands; keep band-rounded height <= max_h
                // so terminals that paint full 6px bands never spill past view_rows.
                let safe_h = compute_sixel_safe_pixel_height(view_rows, cell_px.1.max(1));
                if safe_h >= 6 && crop_h.div_ceil(6) * 6 > max_h {
                    crop_h = safe_h;
                }
                if crop_w == 0 || crop_h == 0 {
                    return None;
                }
                let draw_cols = crop_w.div_ceil(cell_w).clamp(1, view_cols as u32) as u16;
                let draw_rows = (crop_h.div_ceil(6) * 6)
                    .div_ceil(cell_h)
                    .clamp(1, view_rows as u32) as u16;
                let payload = encode_sixel_indexed_slice(
                    palette,
                    indexed,
                    *width as usize,
                    x0 as usize,
                    y0 as usize,
                    crop_w as usize,
                    crop_h as usize,
                );
                Some((Cow::Owned(payload), draw_cols, draw_rows))
            }
            PixelScrollBacking::Source {
                image,
                target_px_w,
                target_px_h,
                cell_px,
            } => {
                let cell_w = cell_px.0.max(1) as u32;
                let cell_h = cell_px.1.max(1) as u32;
                let x0 = (scroll_x as u32).saturating_mul(cell_w);
                let y0 = (scroll_y as u32).saturating_mul(cell_h);
                if x0 >= *target_px_w || y0 >= *target_px_h {
                    return None;
                }
                let max_w = (view_cols as u32).saturating_mul(cell_w);
                let max_h = (view_rows as u32).saturating_mul(cell_h);
                let crop_w = (*target_px_w - x0).min(max_w);
                let crop_h = (*target_px_h - y0).min(max_h);
                if crop_w == 0 || crop_h == 0 {
                    return None;
                }
                let draw_cols = crop_w.div_ceil(cell_w).clamp(1, view_cols as u32) as u16;
                let draw_rows = crop_h.div_ceil(cell_h).clamp(1, view_rows as u32) as u16;

                let src_w = image.width();
                let src_h = image.height();
                if src_w == 0 || src_h == 0 {
                    return None;
                }
                let src_x0 = ((x0 as u64 * src_w as u64) / (*target_px_w as u64))
                    .min((src_w - 1) as u64) as u32;
                let src_y0 = ((y0 as u64 * src_h as u64) / (*target_px_h as u64))
                    .min((src_h - 1) as u64) as u32;
                let src_crop_w = ((crop_w as u64 * src_w as u64).div_ceil(*target_px_w as u64))
                    .clamp(1, (src_w - src_x0) as u64) as u32;
                let src_crop_h = ((crop_h as u64 * src_h as u64).div_ceil(*target_px_h as u64))
                    .clamp(1, (src_h - src_y0) as u64) as u32;

                let cropped = image.crop_imm(src_x0, src_y0, src_crop_w, src_crop_h);
                let png_bytes = encode_png(&cropped).ok()?;
                let payload = match self.protocol {
                    TerminalImageProtocol::Kitty => {
                        let fit_axis = choose_kitty_fit_axis(
                            cropped.width(),
                            cropped.height(),
                            draw_cols,
                            draw_rows,
                            *cell_px,
                        );
                        encode_kitty_tui_payload(&png_bytes, fit_axis)
                    }
                    TerminalImageProtocol::ITerm2 => {
                        encode_iterm2_tui_payload(&png_bytes, draw_cols, draw_rows)
                    }
                    TerminalImageProtocol::Sixel | TerminalImageProtocol::Halfblock => {
                        return None;
                    }
                };
                Some((Cow::Owned(payload), draw_cols, draw_rows))
            }
        }
    }
}

/// Decodes raster/SVG image bytes and renders aspect-ratio-preserving Truecolor Half-Blocks (`▀`)
/// alpha-composited against [`DEFAULT_PREVIEW_BG_RGB`] (`#1E1F22`) for `ratatui`.
pub fn render_halfblocks(
    bytes: &[u8],
    max_cols: u16,
    max_rows: u16,
) -> Result<RenderedTerminalImage> {
    decode_and_render_halfblocks(bytes, max_cols, max_rows, DEFAULT_PREVIEW_BG_RGB)
}

/// Decodes raster/SVG image bytes and renders Truecolor Half-Blocks (`▀`) composited over `bg_rgb`.
pub fn render_halfblocks_with_bg(
    bytes: &[u8],
    max_cols: u16,
    max_rows: u16,
    bg_rgb: (u8, u8, u8),
) -> Result<RenderedTerminalImage> {
    decode_and_render_halfblocks(bytes, max_cols, max_rows, bg_rgb)
}

/// Decodes an image buffer and renders aspect-ratio-preserving Truecolor Unicode Half-Blocks (`▀`)
/// for `ratatui` using the default `1:2` cell aspect ratio (`(8, 16)`).
pub fn decode_and_render_halfblocks(
    bytes: &[u8],
    max_cols: u16,
    max_rows: u16,
    bg_rgb: (u8, u8, u8),
) -> Result<RenderedTerminalImage> {
    decode_and_render_halfblocks_with_cell_px(
        bytes,
        FitBox::fixed(max_cols, max_rows),
        bg_rgb,
        (8, 16),
    )
}

/// Decodes an image buffer and renders Truecolor Unicode Half-Blocks (`▀`) with actual terminal
/// cell pixel dimensions (`cell_px`) so physical aspect ratio matches the source image.
pub fn decode_and_render_halfblocks_with_cell_px(
    bytes: &[u8],
    fit: FitBox,
    bg_rgb: (u8, u8, u8),
    cell_px: (u16, u16),
) -> Result<RenderedTerminalImage> {
    reject_html_bytes(bytes)?;
    let svg_rasterized = if looks_like_svg_bytes(bytes) {
        Some(rasterize_svg_png(bytes, fit, cell_px)?)
    } else {
        None
    };
    let (decode_bytes, format_label) = match svg_rasterized.as_deref() {
        Some(png_bytes) => (png_bytes, "SVG".to_string()),
        None => {
            let guessed = image::guess_format(bytes).ok();
            (bytes, format_label_for(guessed))
        }
    };
    let dyn_img = image::load_from_memory(decode_bytes).context("Failed to decode image")?;
    let rgba = dyn_img.into_rgba8();
    let (width_px, height_px) = rgba.dimensions();
    if width_px == 0 || height_px == 0 {
        bail!("Image dimensions are 0x0");
    }

    let (target_w, target_h) = compute_halfblock_dims(width_px, height_px, fit, cell_px);
    let resized = image::imageops::resize(&rgba, target_w, target_h, FilterType::Triangle);
    let lines = render_rgba_to_halfblock_lines(&resized, bg_rgb);

    Ok(RenderedTerminalImage {
        width_px,
        height_px,
        cols: target_w as u16,
        rows: (target_h / 2) as u16,
        format_label,
        protocol: TerminalImageProtocol::Halfblock,
        lines,
        pixel_payload: None,
        scroll_backing: None,
    })
}

/// Decodes and renders an image using the requested terminal graphics protocol
/// (`Kitty`, `ITerm2`, `Sixel`, or `Halfblock`).
pub fn decode_and_render_for_protocol(
    bytes: &[u8],
    fit: FitBox,
    bg_rgb: (u8, u8, u8),
    caps: TerminalGraphicsCaps,
) -> Result<RenderedTerminalImage> {
    reject_html_bytes(bytes)?;
    let mut caps = caps;
    if caps.protocol == TerminalImageProtocol::Sixel {
        caps.cell_px = caps.sixel_cell_px();
    }
    if caps.protocol == TerminalImageProtocol::Halfblock {
        return decode_and_render_halfblocks_with_cell_px(bytes, fit, bg_rgb, caps.cell_px);
    }

    let svg_rasterized = if looks_like_svg_bytes(bytes) {
        Some(rasterize_svg_png(bytes, fit, caps.cell_px)?)
    } else {
        None
    };
    let (decode_bytes, guessed, format_label) = match svg_rasterized.as_deref() {
        Some(png_bytes) => (png_bytes, Some(ImageFormat::Png), "SVG".to_string()),
        None => {
            let guessed = image::guess_format(bytes).ok();
            (bytes, guessed, format_label_for(guessed))
        }
    };
    let dyn_img = image::load_from_memory(decode_bytes).context("Failed to decode image")?;
    let (width_px, height_px) = (dyn_img.width(), dyn_img.height());
    if width_px == 0 || height_px == 0 {
        bail!("Image dimensions are 0x0");
    }

    let (target_px_w, target_px_h, occ_cols, occ_rows) =
        compute_pixel_fit_for_protocol(width_px, height_px, fit, caps.cell_px, caps.protocol);

    // Kitty and iTerm2 scale the transmitted image to the placement, so decoded pixels beyond the
    // placement's pixel size only cost memory. An unprobed cell size can underestimate a HiDPI
    // cell, so it keeps 2x headroom.
    let headroom = if caps.cell_px_exact { 1 } else { 2 };
    let cap_w = target_px_w.saturating_mul(headroom).min(MAX_RENDER_PX_W);
    let cap_h = target_px_h.saturating_mul(headroom).min(MAX_RENDER_PX_H);
    let within_cap = width_px <= cap_w && height_px <= cap_h;

    let (payload, scroll_backing) = match caps.protocol {
        TerminalImageProtocol::Kitty => {
            let source_img = if within_cap {
                dyn_img
            } else {
                fit_within_max_bounds(&dyn_img, cap_w, cap_h)
            };
            let png_owned;
            let png_bytes: &[u8] = if matches!(guessed, Some(ImageFormat::Png)) && within_cap {
                decode_bytes
            } else {
                png_owned = encode_png(&source_img)?;
                &png_owned
            };
            let fit_axis = choose_kitty_fit_axis(
                source_img.width(),
                source_img.height(),
                occ_cols,
                occ_rows,
                caps.cell_px,
            );
            let backing = PixelScrollBacking::Source {
                image: Arc::new(source_img),
                target_px_w,
                target_px_h,
                cell_px: caps.cell_px,
            };
            (encode_kitty_tui_payload(png_bytes, fit_axis), Some(backing))
        }
        TerminalImageProtocol::ITerm2 => {
            let source_img = if within_cap {
                dyn_img
            } else {
                fit_within_max_bounds(&dyn_img, cap_w, cap_h)
            };
            let encoded_owned;
            // The original file still passes through whole (it is size-capped and keeps GIF
            // animation); only the decoded scroll backing is held at placement size.
            let raw_bytes: &[u8] = if matches!(
                guessed,
                Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP)
            ) && decode_bytes.len() <= MAX_ITERM2_RAW_BYTES
                && width_px <= MAX_RENDER_PX_W
                && height_px <= MAX_RENDER_PX_H
            {
                decode_bytes
            } else {
                encoded_owned = encode_png(&source_img)?;
                &encoded_owned
            };
            let payload = encode_iterm2_tui_payload(raw_bytes, occ_cols, occ_rows);
            let backing = PixelScrollBacking::Source {
                image: Arc::new(source_img),
                target_px_w,
                target_px_h,
                cell_px: caps.cell_px,
            };
            (payload, Some(backing))
        }
        TerminalImageProtocol::Sixel => {
            let flat_rgba: Vec<u8> = match dyn_img {
                DynamicImage::ImageRgb8(rgb) => {
                    let resized = if width_px == target_px_w && height_px == target_px_h {
                        rgb
                    } else {
                        image::imageops::resize(
                            &rgb,
                            target_px_w,
                            target_px_h,
                            FilterType::Lanczos3,
                        )
                    };
                    let raw_rgb = resized.into_raw();
                    let mut out = Vec::with_capacity((target_px_w * target_px_h * 4) as usize);
                    for px in raw_rgb.as_chunks::<3>().0 {
                        out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                    }
                    out
                }
                other => {
                    let rgba = other.into_rgba8();
                    let resized = if width_px == target_px_w && height_px == target_px_h {
                        rgba
                    } else {
                        image::imageops::resize(
                            &rgba,
                            target_px_w,
                            target_px_h,
                            FilterType::Lanczos3,
                        )
                    };
                    let mut raw = resized.into_raw();
                    blend_over_bg_inplace(&mut raw, bg_rgb);
                    raw
                }
            };
            let (palette, indexed) =
                quantize_rgba_to_256(&flat_rgba, target_px_w as usize, target_px_h as usize);
            let payload = encode_sixel_indexed_slice(
                &palette,
                &indexed,
                target_px_w as usize,
                0,
                0,
                target_px_w as usize,
                target_px_h as usize,
            );
            let backing = PixelScrollBacking::SixelIndexed {
                width: target_px_w,
                height: target_px_h,
                cell_px: caps.cell_px,
                palette,
                indexed: Arc::new(indexed),
            };
            (payload, Some(backing))
        }
        TerminalImageProtocol::Halfblock => unreachable!("handled above"),
    };

    Ok(RenderedTerminalImage {
        width_px,
        height_px,
        cols: occ_cols,
        rows: occ_rows,
        format_label,
        protocol: caps.protocol,
        lines: Vec::new(),
        pixel_payload: Some(payload.into()),
        scroll_backing,
    })
}

/// Alias for [`render_ansi_stdout`] kept for BiteFoundry CLI compatibility.
pub fn render_for_stdout(bytes: &[u8], max_cols: u16, max_rows: u16) -> Result<String> {
    render_ansi_stdout(bytes, max_cols, max_rows)
}

/// Renders an image for CLI stdout using an explicit legacy [`TerminalGraphicsProtocol`].
pub fn render_for_stdout_with_protocol(
    bytes: &[u8],
    max_cols: u16,
    max_rows: u16,
    protocol: TerminalGraphicsProtocol,
) -> Result<String> {
    let caps = TerminalGraphicsCaps {
        protocol: protocol.into(),
        ..Default::default()
    };
    render_ansi_stdout_with_caps(bytes, max_cols, max_rows, caps)
}

/// Renders an image for direct CLI terminal stdout (auto-detecting Kitty / iTerm2 / Sixel / 24-bit ANSI Half-Blocks).
pub fn render_ansi_stdout(bytes: &[u8], max_cols: u16, max_rows: u16) -> Result<String> {
    render_ansi_stdout_with_pref(bytes, max_cols, max_rows, ImageProtocolPreference::Auto)
}

/// Renders an image for direct CLI terminal stdout honoring an explicit or auto-detected protocol preference.
pub fn render_ansi_stdout_with_pref(
    bytes: &[u8],
    max_cols: u16,
    max_rows: u16,
    pref: ImageProtocolPreference,
) -> Result<String> {
    let caps = detect_graphics_caps(pref);
    render_ansi_stdout_with_caps(bytes, max_cols, max_rows, caps)
}

/// Renders an image for direct CLI terminal stdout using pre-probed terminal graphics capabilities.
pub fn render_ansi_stdout_with_caps(
    bytes: &[u8],
    max_cols: u16,
    max_rows: u16,
    caps: TerminalGraphicsCaps,
) -> Result<String> {
    reject_html_bytes(bytes)?;
    let fit = FitBox::fixed(max_cols, max_rows);
    match caps.protocol {
        TerminalImageProtocol::ITerm2 => {
            let svg_rasterized = if looks_like_svg_bytes(bytes) {
                Some(rasterize_svg_png(bytes, fit, caps.cell_px)?)
            } else {
                None
            };
            let decode_bytes = svg_rasterized.as_deref().unwrap_or(bytes);
            let guessed = image::guess_format(decode_bytes).ok();
            let dyn_img =
                image::load_from_memory(decode_bytes).context("Failed to decode image")?;
            let (width_px, height_px) = (dyn_img.width(), dyn_img.height());
            if width_px == 0 || height_px == 0 {
                bail!("Image dimensions are 0x0");
            }
            let (cols, _) = compute_halfblock_dims(width_px, height_px, fit, caps.cell_px);
            let encoded_owned;
            let raw_bytes: &[u8] = if matches!(
                guessed,
                Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP)
            ) && decode_bytes.len() <= MAX_ITERM2_RAW_BYTES
                && width_px <= MAX_RENDER_PX_W
                && height_px <= MAX_RENDER_PX_H
            {
                decode_bytes
            } else {
                let bounded = fit_within_max_bounds(&dyn_img, MAX_RENDER_PX_W, MAX_RENDER_PX_H);
                encoded_owned = encode_png(&bounded)?;
                &encoded_owned
            };
            Ok(encode_iterm2_stdout_payload(raw_bytes, cols))
        }
        TerminalImageProtocol::Kitty => kitty_stdout(bytes, fit, caps.cell_px, None, None),
        TerminalImageProtocol::Sixel => {
            let rendered = decode_and_render_for_protocol(bytes, fit, (0, 0, 0), caps)?;
            let mut out = rendered
                .pixel_payload
                .as_deref()
                .unwrap_or_default()
                .to_owned();
            out.push('\n');
            Ok(out)
        }
        TerminalImageProtocol::Halfblock => {
            let rendered =
                decode_and_render_halfblocks_with_cell_px(bytes, fit, (0, 0, 0), caps.cell_px)?;
            Ok(halfblock_lines_to_ansi(
                &rendered.lines,
                rendered.cols,
                rendered.rows,
            ))
        }
    }
}

fn format_label_for(fmt: Option<ImageFormat>) -> String {
    match fmt {
        Some(ImageFormat::Png) => "PNG".to_string(),
        Some(ImageFormat::Jpeg) => "JPEG".to_string(),
        Some(ImageFormat::Gif) => "GIF".to_string(),
        Some(ImageFormat::WebP) => "WEBP".to_string(),
        Some(other) => format!("{other:?}").to_ascii_uppercase(),
        None => "IMAGE".to_string(),
    }
}

/// Renders a Kitty PNG at its native size or scaled proportionally to explicit cell bounds.
pub fn render_kitty_png_fitted(
    bytes: &[u8],
    width_cols: Option<u16>,
    height_rows: Option<u16>,
    cell_px: (u16, u16),
) -> Result<String> {
    reject_html_bytes(bytes)?;
    kitty_stdout(
        bytes,
        FitBox::fixed(width_cols.unwrap_or(80), height_rows.unwrap_or(24)),
        cell_px,
        width_cols,
        height_rows,
    )
}

fn kitty_stdout(
    bytes: &[u8],
    fit: FitBox,
    cell_px: (u16, u16),
    width: Option<u16>,
    height: Option<u16>,
) -> Result<String> {
    use crate::KittyFitAxis::*;
    let svg_rasterized = if looks_like_svg_bytes(bytes) {
        Some(rasterize_svg_png(bytes, fit, cell_px)?)
    } else {
        None
    };
    let decode_bytes = svg_rasterized.as_deref().unwrap_or(bytes);
    let guessed = image::guess_format(decode_bytes).ok();
    let dyn_img = image::load_from_memory(decode_bytes).context("Failed to decode image")?;
    let (width_px, height_px) = (dyn_img.width(), dyn_img.height());
    if width_px == 0 || height_px == 0 {
        bail!("Image dimensions are 0x0");
    }
    let png_owned;
    let png_bytes: &[u8] = if matches!(guessed, Some(ImageFormat::Png))
        && width_px <= MAX_RENDER_PX_W
        && height_px <= MAX_RENDER_PX_H
    {
        decode_bytes
    } else {
        let bounded = fit_within_max_bounds(&dyn_img, MAX_RENDER_PX_W, MAX_RENDER_PX_H);
        png_owned = encode_png(&bounded)?;
        &png_owned
    };
    let axis = match (width, height) {
        (Some(w), Some(h)) => Some(choose_kitty_fit_axis(width_px, height_px, w, h, cell_px)),
        (Some(w), None) => Some(Cols(w)),
        (None, Some(h)) => Some(Rows(h)),
        _ => None,
    };
    Ok(encode_kitty_stdout_payload(png_bytes, axis))
}
