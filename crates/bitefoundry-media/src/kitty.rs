//! Kitty Graphics Protocol (`APC G`) and iTerm2 (`OSC 1337`) image encoders and PNG utilities.

use std::fmt::Write as _;

use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD as B64_STANDARD, Engine as _};
use image::{
    codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder},
    imageops::FilterType,
    DynamicImage, ExtendedColorType, ImageEncoder,
};

use crate::protocol::{KittyFitAxis, KITTY_PREVIEW_IMAGE_ID};

/// Returns the Kitty graphics delete sequence for the fixed TUI preview placement
/// (`q=2` suppresses terminal responses).
pub fn kitty_delete_preview_sequence() -> &'static str {
    "\x1b_Ga=d,d=i,i=4242,q=2\x1b\\"
}

/// Deletes all visible Kitty graphics placements and frees unused image data (`d=A`, `q=2` quiet).
pub fn kitty_delete_all_sequence() -> &'static str {
    "\x1b_Ga=d,d=A,q=2\x1b\\"
}

/// Picks the single constraining axis (`Cols` OR `Rows`, never both) so Kitty / WezTerm / Ghostty
/// preserves the image's exact native pixel aspect ratio without stretching.
pub fn choose_kitty_fit_axis(
    src_w: u32,
    src_h: u32,
    occ_cols: u16,
    occ_rows: u16,
    cell_px: (u16, u16),
) -> KittyFitAxis {
    let cw = cell_px.0.max(1) as u64;
    let ch = cell_px.1.max(1) as u64;
    let lhs = (src_w as u64).saturating_mul((occ_rows.max(1) as u64).saturating_mul(ch));
    let rhs = (src_h as u64).saturating_mul((occ_cols.max(1) as u64).saturating_mul(cw));
    if lhs >= rhs {
        KittyFitAxis::Cols(occ_cols.max(1))
    } else {
        KittyFitAxis::Rows(occ_rows.max(1))
    }
}

pub(crate) fn encode_kitty_tui_payload(png_bytes: &[u8], fit_axis: KittyFitAxis) -> String {
    let b64 = B64_STANDARD.encode(png_bytes);
    let total = b64.len().div_ceil(4096).max(1);
    let mut out = String::with_capacity(b64.len() + total * 48);
    for (idx, chunk_bytes) in b64.as_bytes().chunks(4096).enumerate() {
        let chunk = std::str::from_utf8(chunk_bytes).expect("base64 is valid ASCII");
        let more = if idx + 1 < total { 1 } else { 0 };
        if idx == 0 {
            match fit_axis {
                KittyFitAxis::Cols(c) => {
                    let _ = write!(
                        out,
                        "\x1b_Gf=100,a=T,q=2,i={KITTY_PREVIEW_IMAGE_ID},c={c},C=1,m={more};{chunk}\x1b\\"
                    );
                }
                KittyFitAxis::Rows(r) => {
                    let _ = write!(
                        out,
                        "\x1b_Gf=100,a=T,q=2,i={KITTY_PREVIEW_IMAGE_ID},r={r},C=1,m={more};{chunk}\x1b\\"
                    );
                }
            }
        } else {
            let _ = write!(out, "\x1b_Gq=2,m={more};{chunk}\x1b\\");
        }
    }
    out
}

pub(crate) fn encode_kitty_stdout_payload(png_bytes: &[u8]) -> String {
    let b64 = B64_STANDARD.encode(png_bytes);
    let total = b64.len().div_ceil(4096).max(1);
    let mut out = String::with_capacity(b64.len() + total * 24 + 1);
    for (idx, chunk_bytes) in b64.as_bytes().chunks(4096).enumerate() {
        let chunk = std::str::from_utf8(chunk_bytes).expect("base64 is valid ASCII");
        let more = if idx + 1 < total { 1 } else { 0 };
        if idx == 0 {
            let _ = write!(out, "\x1b_Gf=100,a=T,m={more};{chunk}\x1b\\");
        } else {
            let _ = write!(out, "\x1b_Gm={more};{chunk}\x1b\\");
        }
    }
    out.push('\n');
    out
}

pub(crate) fn encode_iterm2_tui_payload(raw_bytes: &[u8], cols: u16, rows: u16) -> String {
    let b64 = B64_STANDARD.encode(raw_bytes);
    format!(
        "\x1b]1337;File=inline=1;width={cols};height={rows};preserveAspectRatio=1;doNotMoveCursor=1:{b64}\x07"
    )
}

pub(crate) fn encode_iterm2_stdout_payload(raw_bytes: &[u8], cols: u32) -> String {
    let b64 = B64_STANDARD.encode(raw_bytes);
    format!("\x1b]1337;File=inline=1;width={cols};preserveAspectRatio=1:{b64}\x07\n")
}

pub(crate) fn fit_within_max_bounds(img: &DynamicImage, max_w: u32, max_h: u32) -> DynamicImage {
    let (w, h) = (img.width(), img.height());
    if w <= max_w && h <= max_h {
        return img.clone();
    }
    let scale = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    let nw = ((w as f64 * scale).round() as u32).clamp(1, max_w);
    let nh = ((h as f64 * scale).round() as u32).clamp(1, max_h);
    img.resize_exact(nw, nh, FilterType::Lanczos3)
}

pub(crate) fn encode_png(img: &DynamicImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::NoFilter);
    match img {
        DynamicImage::ImageRgb8(rgb) => {
            encoder
                .write_image(
                    rgb.as_raw(),
                    rgb.width(),
                    rgb.height(),
                    ExtendedColorType::Rgb8,
                )
                .context("Failed to encode PNG")?;
        }
        DynamicImage::ImageRgba8(rgba) => {
            encoder
                .write_image(
                    rgba.as_raw(),
                    rgba.width(),
                    rgba.height(),
                    ExtendedColorType::Rgba8,
                )
                .context("Failed to encode PNG")?;
        }
        other => {
            let rgba = other.to_rgba8();
            encoder
                .write_image(
                    rgba.as_raw(),
                    rgba.width(),
                    rgba.height(),
                    ExtendedColorType::Rgba8,
                )
                .context("Failed to encode PNG")?;
        }
    }
    Ok(out)
}
