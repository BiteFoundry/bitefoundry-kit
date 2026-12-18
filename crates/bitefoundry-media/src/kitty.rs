//! Kitty Graphics Protocol (`APC G`) and iTerm2 (`OSC 1337`) image encoders and PNG utilities.

use crate::{delete_kitty_image_with_passthrough, write_tmux_passthrough};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io;

/// One owner per terminal session. Preview slots and web bands use opposite
/// halves of the ID space. Spread consecutive process IDs apart within each half.
#[derive(Debug)]
pub struct KittyImageIds {
    pub(crate) passthrough: bool,
    pub(crate) previews: BTreeSet<u32>,
    bands: BTreeSet<u32>,
}

impl KittyImageIds {
    pub fn new(passthrough: bool) -> Self {
        Self {
            passthrough,
            previews: BTreeSet::new(),
            bands: BTreeSet::new(),
        }
    }

    pub fn preview_id(&self, index: u32) -> u32 {
        let base = std::process::id().wrapping_mul(0x9e37_79b1);
        1 + ((u64::from(base) + u64::from(index)) % 0x7fff_ffff) as u32
    }
    pub fn band_id(&self, index: u32) -> u32 {
        self.preview_id(index) | 0x8000_0000
    }

    pub fn delete_previews(&mut self, out: &mut impl io::Write) -> io::Result<()> {
        delete_sent(out, &mut self.previews, self.passthrough)
    }

    /// Clear the caller's previous RGBA frame when retiring its bands.
    pub fn delete_bands(&mut self, out: &mut impl io::Write) -> io::Result<()> {
        delete_sent(out, &mut self.bands, self.passthrough)
    }
}

fn delete_sent(
    out: &mut impl io::Write,
    ids: &mut BTreeSet<u32>,
    passthrough: bool,
) -> io::Result<()> {
    while let Some(&id) = ids.first() {
        delete_kitty_image_with_passthrough(out, id, passthrough)?;
        ids.pop_first();
    }
    Ok(())
}

pub(crate) fn write_commands(
    out: &mut impl io::Write,
    payload: &str,
    passthrough: bool,
) -> io::Result<usize> {
    let mut written = payload.len();
    for cmd in payload.split_inclusive("\x1b\\") {
        write_tmux_passthrough(out, cmd.as_bytes(), passthrough)?;
        if passthrough {
            written += b"\x1bPtmux;\x1b\\".len() + cmd.matches('\x1b').count();
        }
    }
    Ok(written)
}

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64_STANDARD, Engine as _};
use image::{
    codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder},
    imageops::FilterType,
    DynamicImage, ExtendedColorType, ImageEncoder,
};

use crate::pixel_layer::mark_global_kitty_used;
use crate::protocol::{CanvasBandGeom, KittyFitAxis, KITTY_PREVIEW_IMAGE_ID};

/// Terminal rows of one Kitty image band; the last band of a canvas holds the rows left over.
pub const KITTY_BAND_ROWS: u16 = 4;

/// Kitty image id of band `0` of a dirty-band canvas; band `n` is `KITTY_BAND_ID_BASE + n`.
///
/// Id reservation contract:
/// - Band ids (`4300..`) are disjoint from the preview ids, which start at
///   [`KITTY_PREVIEW_IMAGE_ID`] (`4242`) and leave room for 58 simultaneous preview slots
///   (`4242..=4299`, see [`crate::rewrite_kitty_image_id`]).
/// - A band canvas and [`crate::emit_pixel_payloads`] must not share a screen at the same time:
///   the latter emits `a=d,d=A`, which deletes every band.
/// - Callers MUST clear `prev_rgba` after writing [`crate::kitty_cleanup_sequence`] and after any
///   [`CanvasBandGeom`] resize or origin change, so the next frame sends every band again.
pub const KITTY_BAND_ID_BASE: u32 = 4300;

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

pub(crate) fn encode_kitty_stdout_payload(png_bytes: &[u8], axis: Option<KittyFitAxis>) -> String {
    let size = match axis {
        Some(KittyFitAxis::Cols(c)) => format!("c={c},"),
        Some(KittyFitAxis::Rows(r)) => format!("r={r},"),
        None => String::new(),
    };
    let b64 = B64_STANDARD.encode(png_bytes);
    let total = b64.len().div_ceil(4096).max(1);
    let mut out = String::with_capacity(b64.len() + total * 24 + 1);
    for (idx, chunk_bytes) in b64.as_bytes().chunks(4096).enumerate() {
        let chunk = std::str::from_utf8(chunk_bytes).expect("base64 is valid ASCII");
        let more = if idx + 1 < total { 1 } else { 0 };
        if idx == 0 {
            let _ = write!(out, "\x1b_Gf=100,a=T,{size}m={more};{chunk}\x1b\\");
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

/// Encodes a tightly packed RGBA8 buffer (`px_w * px_h * 4` bytes) as a PNG tuned for speed
/// (`CompressionType::Fast` with the `Sub` row filter). The fast deflate mode barely compresses
/// unfiltered RGBA, so `Sub` makes UI and slide frames about 12x smaller and still encodes them
/// faster than `NoFilter`. `Err` on empty dimensions or a length mismatch.
pub fn encode_png_rgba_fast(rgba: &[u8], px_w: u32, px_h: u32) -> Result<Vec<u8>> {
    let expected = (px_w as usize)
        .checked_mul(px_h as usize)
        .and_then(|px| px.checked_mul(4));
    ensure!(
        px_w > 0 && px_h > 0 && expected == Some(rgba.len()),
        "RGBA buffer of {} bytes does not match {px_w}x{px_h} pixels",
        rgba.len()
    );
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::Sub)
        .write_image(rgba, px_w, px_h, ExtendedColorType::Rgba8)
        .context("Failed to encode PNG")?;
    Ok(out)
}

/// Encodes an RGBA8 band as one Kitty image (`a=T`, quiet, cursor left in place) scaled to
/// `cols x rows` cells under `image_id`, in base64 chunks of at most 4096 bytes. The sequence
/// carries no cursor movement: the image lands at the current cursor cell.
pub fn encode_kitty_band_rgba(
    rgba: &[u8],
    px_w: u32,
    px_h: u32,
    cols: u16,
    rows: u16,
    image_id: u32,
) -> Result<String> {
    let b64 = B64_STANDARD.encode(encode_png_rgba_fast(rgba, px_w, px_h)?);
    let mut out = String::with_capacity(b64.len() + b64.len().div_ceil(4096) * 16 + 64);
    let mut rest = b64.as_str();
    let mut first = true;
    loop {
        // Base64 is ASCII, so every byte offset is a character boundary.
        let (chunk, tail) = rest.split_at(rest.len().min(4096));
        let more = u8::from(!tail.is_empty());
        if first {
            let _ = write!(
                out,
                "\x1b_Gf=100,a=T,q=2,i={image_id},c={cols},r={rows},C=1,m={more};{chunk}\x1b\\"
            );
            first = false;
        } else {
            let _ = write!(out, "\x1b_Gq=2,m={more};{chunk}\x1b\\");
        }
        if tail.is_empty() {
            return Ok(out);
        }
        rest = tail;
    }
}

/// Writes the [`KITTY_BAND_ROWS`]-row bands of `cur_rgba` that differ from `prev_rgba` as Kitty
/// images, each at its terminal position under an id of its own ([`KITTY_BAND_ID_BASE`] + band
/// index), so that sending a band again replaces it. A `prev_rgba` of another size (first frame,
/// resize) sends every band. Records `cur_rgba` in `prev_rgba` and returns the canvas rows sent
/// and the bytes written.
///
/// `Err` when `cur_rgba` is not `geom.px_w * geom.rows * geom.cell_h * 4` bytes. See
/// [`KITTY_BAND_ID_BASE`] for when `prev_rgba` must be cleared.
pub fn emit_kitty_dirty_bands<W: io::Write>(
    out: &mut W,
    cur_rgba: &[u8],
    prev_rgba: &mut Vec<u8>,
    geom: CanvasBandGeom,
) -> Result<(u16, usize)> {
    emit_bands(out, cur_rgba, prev_rgba, geom, None)
}

/// Emit only changed bands, sharing the session's ID range and passthrough policy.
pub fn emit_kitty_dirty_bands_with_options(
    out: &mut impl io::Write,
    cur_rgba: &[u8],
    prev_rgba: &mut Vec<u8>,
    geom: CanvasBandGeom,
    ids: &mut KittyImageIds,
) -> Result<(u16, usize)> {
    emit_bands(out, cur_rgba, prev_rgba, geom, Some(ids))
}

fn emit_bands(
    out: &mut impl io::Write,
    cur_rgba: &[u8],
    prev_rgba: &mut Vec<u8>,
    geom: CanvasBandGeom,
    mut ids: Option<&mut KittyImageIds>,
) -> Result<(u16, usize)> {
    let row_bytes = geom.row_bytes_for(cur_rgba.len()).with_context(|| {
        format!(
            "RGBA frame of {} bytes does not match {geom:?}",
            cur_rgba.len()
        )
    })?;
    if row_bytes == 0 {
        return Ok((0, 0));
    }
    let all = prev_rgba.len() != cur_rgba.len();
    let (mut sent_rows, mut written) = (0u16, 0usize);
    let starts = (0..geom.rows).step_by(usize::from(KITTY_BAND_ROWS));
    for (band, row0) in starts.enumerate() {
        let rows = KITTY_BAND_ROWS.min(geom.rows - row0);
        let span = usize::from(row0) * row_bytes..usize::from(row0 + rows) * row_bytes;
        if !all && cur_rgba[span.clone()] == prev_rgba[span.clone()] {
            continue;
        }
        let pos = geom.cursor_to_row(row0);
        let id = ids
            .as_ref()
            .map_or(KITTY_BAND_ID_BASE + band as u32, |owner| {
                owner.band_id(band as u32)
            });
        let seq = encode_kitty_band_rgba(
            &cur_rgba[span],
            geom.px_w,
            u32::from(rows) * u32::from(geom.cell_h),
            geom.cols,
            rows,
            id,
        )?;
        out.write_all(pos.as_bytes())?;
        written += pos.len()
            + write_commands(
                out,
                &seq,
                ids.as_ref().is_some_and(|owner| owner.passthrough),
            )?;
        if let Some(owner) = ids.as_mut() {
            owner.bands.insert(id);
        }
        sent_rows += rows;
    }
    if sent_rows > 0 {
        if ids.is_none() {
            mark_global_kitty_used();
        }
        prev_rgba.clear();
        prev_rgba.extend_from_slice(cur_rgba);
    }
    Ok((sent_rows, written))
}

/// Encodes an RGBA8 frame as a PNG once and wraps it in an iTerm2 `OSC 1337` inline image
/// stretched to `cols x rows` cells (cursor left in place). `Err` on a length mismatch.
pub fn encode_iterm2_rgba(
    rgba: &[u8],
    px_w: u32,
    px_h: u32,
    cols: u16,
    rows: u16,
) -> Result<String> {
    let png = encode_png_rgba_fast(rgba, px_w, px_h)?;
    Ok(encode_iterm2_tui_payload(&png, cols, rows))
}

pub(crate) fn encode_png(img: &DynamicImage) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    // Same pair as `encode_png_rgba_fast`: smaller and faster than `NoFilter` on photos too.
    let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::Sub);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pixel_layer::{
        kitty_cleanup_sequence, reset_global_kitty_used, rewrite_kitty_image_id,
        was_global_kitty_used, GLOBAL_KITTY_TEST_LOCK,
    };

    const HEAD: &str = "\x1b_Gf=100,a=T,q=2,";

    /// 41 canvas rows under a one-row toolbar: ten bands of four and a last one of a single row.
    const GEOM: CanvasBandGeom = CanvasBandGeom {
        origin_col: 0,
        origin_row: 1,
        cols: 110,
        rows: 41,
        px_w: 1100,
        cell_h: 20,
    };
    const ROW_BYTES: usize = 1100 * 20 * 4;

    /// A white canvas, the terminal that shows it and the bytes that put it there.
    fn shown(geom: CanvasBandGeom) -> (Vec<u8>, Vec<u8>, String) {
        let cur = vec![0xFF; geom.px_w as usize * usize::from(geom.rows * geom.cell_h) * 4];
        let (mut prev, mut out) = (Vec::new(), Vec::new());
        let sent = emit_kitty_dirty_bands(&mut out, &cur, &mut prev, geom).unwrap();
        assert_eq!(sent, (geom.rows, out.len()));
        assert_eq!(prev, cur);
        (cur, prev, String::from_utf8(out).unwrap())
    }

    /// Sets one pixel of canvas row `row` and sends what changed.
    fn touch(row: usize) -> (u16, String) {
        let (mut cur, mut prev, _) = shown(GEOM);
        cur[row * ROW_BYTES + 8] = 0;
        let mut out = Vec::new();
        let (rows, bytes) = emit_kitty_dirty_bands(&mut out, &cur, &mut prev, GEOM).unwrap();
        assert_eq!((bytes, &prev), (out.len(), &cur));
        (rows, String::from_utf8(out).unwrap())
    }

    #[test]
    fn band_ids_are_reserved_above_the_preview_slots() {
        assert_eq!((KITTY_PREVIEW_IMAGE_ID, KITTY_BAND_ID_BASE), (4242, 4300));
        assert_eq!(KITTY_BAND_ROWS, 4);
        // Preview slots 0..58 keep ids below the first band id; slot 58 would collide.
        let preview = format!("{HEAD}i={KITTY_PREVIEW_IMAGE_ID},c=20,C=1,m=0;AAAA\x1b\\");
        let last = rewrite_kitty_image_id(preview.as_str().into(), 57);
        assert!(last.contains("i=4299,"));
        assert_eq!(KITTY_PREVIEW_IMAGE_ID + 58, KITTY_BAND_ID_BASE);
        // The cleanup sequence deletes every image (`d=A`), bands included, which is why
        // `prev_rgba` must be cleared after it and why bands cannot share a screen with
        // `emit_pixel_payloads`.
        let cleanup = String::from_utf8_lossy(kitty_cleanup_sequence());
        assert!(cleanup.contains(kitty_delete_all_sequence()));
        let (cur, mut prev, _) = shown(GEOM);
        prev.clear();
        let mut out = Vec::new();
        let sent = emit_kitty_dirty_bands(&mut out, &cur, &mut prev, GEOM).unwrap();
        assert_eq!(sent.0, GEOM.rows);
    }

    #[test]
    fn mismatched_frames_are_errors_not_panics() {
        let (cur, mut prev, _) = shown(GEOM);
        let mut out = Vec::new();
        assert!(emit_kitty_dirty_bands(&mut out, &cur[4..], &mut prev, GEOM).is_err());
        let resized = CanvasBandGeom { rows: 40, ..GEOM };
        assert!(emit_kitty_dirty_bands(&mut out, &cur, &mut prev, resized).is_err());
        let huge = CanvasBandGeom {
            px_w: u32::MAX,
            rows: u16::MAX,
            cell_h: u16::MAX,
            ..GEOM
        };
        assert!(emit_kitty_dirty_bands(&mut out, &cur, &mut prev, huge).is_err());
        assert!(out.is_empty());
        assert_eq!(prev, cur);
        // An empty canvas sends nothing.
        let empty = CanvasBandGeom { rows: 0, ..GEOM };
        let sent = emit_kitty_dirty_bands(&mut out, &[], &mut Vec::new(), empty).unwrap();
        assert_eq!(sent, (0, 0));

        assert!(encode_png_rgba_fast(&[0; 15], 2, 2).is_err());
        assert!(encode_png_rgba_fast(&[], 0, 0).is_err());
        assert!(encode_kitty_band_rgba(&[0; 15], 2, 2, 1, 1, KITTY_BAND_ID_BASE).is_err());
        assert!(encode_iterm2_rgba(&[0; 17], 2, 2, 1, 1).is_err());
    }

    #[test]
    fn a_flat_ui_band_compresses_to_under_a_third() {
        // Dark chrome with 1 px borders and text-like strokes; unfiltered it stays near raw size.
        let (w, h) = (1100u32, 80u32);
        let rgba: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                let (x, y) = (i % w, i / w);
                if y == 0 || x % 220 == 0 {
                    [44, 50, 66, 255]
                } else if (7..16).contains(&(y % 20)) && (x / 3 + y) % 5 < 2 {
                    [201, 209, 217, 255]
                } else {
                    [17, 20, 27, 255]
                }
            })
            .collect();
        let png = encode_png_rgba_fast(&rgba, w, h).unwrap();
        assert!(
            png.len() * 3 < rgba.len(),
            "{} of {}",
            png.len(),
            rgba.len()
        );
        let decoded = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(decoded.into_raw(), rgba);
    }

    #[test]
    fn first_frame_sends_every_band_and_the_last_one_has_the_rows_left() {
        let (cur, mut prev, out) = shown(GEOM);
        assert_eq!(out.matches(HEAD).count(), 11);
        for band in 0..10 {
            let at = format!(
                "\x1b[{};1H{HEAD}i={},c=110,r=4,C=1,m=",
                band * 4 + 2,
                4300 + band
            );
            assert!(out.contains(&at), "band {band}");
        }
        assert!(out.contains(&format!("\x1b[42;1H{HEAD}i=4310,c=110,r=1,C=1,m=")));
        // The same frame again sends nothing.
        let mut idle = Vec::new();
        let sent = emit_kitty_dirty_bands(&mut idle, &cur, &mut prev, GEOM).unwrap();
        assert_eq!((sent, idle.len()), ((0, 0), 0));
    }

    #[test]
    fn one_changed_row_sends_one_band() {
        let (rows, out) = touch(5);
        assert_eq!((rows, out.matches("i=43").count()), (4, 1));
        assert!(out.starts_with(&format!("\x1b[6;1H{HEAD}i=4301,c=110,r=4,C=1,m=")));

        let (rows, out) = touch(40);
        assert_eq!((rows, out.matches("i=43").count()), (1, 1));
        assert!(out.starts_with(&format!("\x1b[42;1H{HEAD}i=4310,c=110,r=1,C=1,m=")));
    }

    #[test]
    fn bands_are_placed_from_the_canvas_origin() {
        let geom = CanvasBandGeom {
            origin_col: 7,
            origin_row: 3,
            cols: 5,
            rows: 6,
            px_w: 10,
            cell_h: 2,
        };
        let (_, _, out) = shown(geom);
        assert_eq!(out.matches(HEAD).count(), 2);
        assert!(out.starts_with(&format!("\x1b[4;8H{HEAD}i=4300,c=5,r=4,C=1,m=0;")));
        assert!(out.contains(&format!("\x1b[8;8H{HEAD}i=4301,c=5,r=2,C=1,m=0;")));
    }

    #[test]
    fn a_band_is_a_png_of_its_rows_in_chunks_of_4096() {
        let (mut cur, mut prev, _) = shown(GEOM);
        // Noise in rows 4..8 that does not compress into one chunk.
        let mut seed = 1u32;
        for byte in &mut cur[4 * ROW_BYTES..8 * ROW_BYTES] {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (seed >> 24) as u8;
        }
        let mut out = Vec::new();
        emit_kitty_dirty_bands(&mut out, &cur, &mut prev, GEOM).unwrap();
        let out = String::from_utf8(out).unwrap();
        let band = decode_band(&out, 4301, 110, 4);
        assert_eq!((band.width(), band.height()), (GEOM.px_w, 80));
        assert_eq!(band.as_raw()[..], cur[4 * ROW_BYTES..8 * ROW_BYTES]);
    }

    fn decode_band(out: &str, id: u32, cols: u16, rows: u16) -> image::RgbaImage {
        let chunks: Vec<(&str, &str)> = out
            .split("\x1b_G")
            .skip(1)
            .map(|apc| apc.strip_suffix("\x1b\\").unwrap().split_once(';').unwrap())
            .collect();
        assert!(chunks.len() > 2);
        let last = chunks.len() - 1;
        for (n, (keys, data)) in chunks.iter().enumerate() {
            let more = u8::from(n < last);
            if n == 0 {
                assert_eq!(
                    *keys,
                    format!("f=100,a=T,q=2,i={id},c={cols},r={rows},C=1,m={more}")
                );
            } else {
                assert_eq!(*keys, format!("q=2,m={more}"));
            }
            assert!(data.len() == 4096 || (n == last && data.len() <= 4096));
        }
        let data: String = chunks.iter().map(|(_, data)| *data).collect();
        image::load_from_memory_with_format(
            &B64_STANDARD.decode(data).unwrap(),
            image::ImageFormat::Png,
        )
        .unwrap()
        .into_rgba8()
    }

    #[test]
    fn png_matches_placement() {
        let _guard = GLOBAL_KITTY_TEST_LOCK.lock().unwrap();
        for (cw, ch) in [(8, 16), (9, 19), (12, 24), (15, 30)] {
            let geom = CanvasBandGeom {
                cols: 115,
                rows: 5,
                px_w: 115 * cw,
                cell_h: ch,
                ..GEOM
            };
            let row_bytes = geom.px_w as usize * ch as usize * 4;
            let mut seed = 1u32;
            let cur: Vec<_> = (0..5 * row_bytes)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 24) as u8
                })
                .collect();
            let mut out = Vec::new();
            emit_kitty_dirty_bands(&mut out, &cur, &mut Vec::new(), geom).unwrap();
            let out = String::from_utf8(out).unwrap();
            let mut bands = out.split("\x1b[").skip(1);
            for (id, start, rows) in [(4300, 0, 4), (4301, 4, 1)] {
                let band = decode_band(bands.next().unwrap(), id, geom.cols, rows);
                assert_eq!(
                    band.dimensions(),
                    (u32::from(geom.cols) * cw, u32::from(rows * ch))
                );
                assert_eq!(
                    band.as_raw()[..],
                    cur[start * row_bytes..(start + rows as usize) * row_bytes]
                );
            }
            assert!(bands.next().is_none());
        }
    }

    #[test]
    fn sending_bands_marks_kitty_as_used_and_an_idle_frame_does_not() {
        let _guard = GLOBAL_KITTY_TEST_LOCK.lock().unwrap();
        reset_global_kitty_used();
        let (cur, mut prev, _) = shown(GEOM);
        assert!(was_global_kitty_used());

        reset_global_kitty_used();
        let mut idle = Vec::new();
        emit_kitty_dirty_bands(&mut idle, &cur, &mut prev, GEOM).unwrap();
        assert!(!was_global_kitty_used());
    }

    #[test]
    fn iterm2_rgba_is_one_png_in_an_osc_1337_inline_file() {
        let rgba: Vec<u8> = (0..6 * 4 * 4).map(|n| (n * 7) as u8).collect();
        let osc = encode_iterm2_rgba(&rgba, 6, 4, 12, 3).unwrap();
        let body = osc
            .strip_prefix(
                "\x1b]1337;File=inline=1;width=12;height=3;preserveAspectRatio=1;doNotMoveCursor=1:",
            )
            .and_then(|rest| rest.strip_suffix('\x07'))
            .expect("OSC 1337 framing");
        let png = B64_STANDARD.decode(body).unwrap();
        assert_eq!(png, encode_png_rgba_fast(&rgba, 6, 4).unwrap());
        let img = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!((img.width(), img.height()), (6, 4));
        assert_eq!(img.as_raw()[..], rgba[..]);
    }
}
