//! DEC VT340 / Windows Terminal Sixel (`DCS q`) quantizer and RLE band encoder.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;

use anyhow::{ensure, Context, Result};

use crate::protocol::{
    compute_sixel_safe_pixel_height, write_tmux_passthrough, CanvasBandGeom, MAX_QUANT_LOOKUP_CACHE,
};

/// Integer Redmean perceptual color distance squared (emphasizes green/luminance accuracy).
pub fn redmean_dist_sq(r1: u8, g1: u8, b1: u8, r2: u8, g2: u8, b2: u8) -> u32 {
    let r_mean = (r1 as u32 + r2 as u32) / 2;
    let dr = (r1 as i32 - r2 as i32).unsigned_abs();
    let dg = (g1 as i32 - g2 as i32).unsigned_abs();
    let db = (b1 as i32 - b2 as i32).unsigned_abs();
    (((512 + r_mean) * dr * dr) >> 8) + 4 * dg * dg + (((767 - r_mean) * db * db) >> 8)
}

/// Encodes opaque RGBA pixel data (`4 * width * height` bytes) into a standard DEC VT340 / Windows Terminal Sixel stream.
pub fn encode_sixel_rgba(flat_rgba: &[u8], width: u32, height: u32) -> String {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || flat_rgba.len() < w * h * 4 {
        return String::from("\x1bP0;1;q\"1;1;0;0\x1b\\");
    }

    let (palette, indexed) = quantize_rgba_to_256(flat_rgba, w, h);
    encode_sixel_indexed_slice(&palette, &indexed, w, 0, 0, w, h)
}

/// Number of terminal rows after which a 6-pixel Sixel band ends exactly on a row boundary
/// (`6 / gcd(cell_h, 6)`; `1` for a `cell_h` of `0`).
pub fn sixel_band_rows(cell_h: u16) -> u16 {
    let (mut a, mut b) = (cell_h, 6);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    6 / a
}

/// A run of canvas rows to repaint with one Sixel image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SixelStrip {
    /// First canvas row (`0` is the terminal row at `CanvasBandGeom::origin_row`).
    pub row0: u16,
    pub rows: u16,
    /// Pixel height actually encoded; a multiple of 6 when the strip reaches the last canvas row,
    /// so no band spills below the canvas.
    pub px_h: u32,
}

/// Rows that differ between `cur_rgba` and `prev_rgba`, widened to whole Sixel bands
/// ([`sixel_band_rows`]). A `prev_rgba` of another size (first frame, resize) makes every row
/// dirty. `Ok(None)` when nothing changed or the strip would be shorter than one 6-pixel band.
///
/// `Err` when `cur_rgba` is not `geom.px_w * geom.rows * geom.cell_h * 4` bytes.
pub fn compute_dirty_sixel_strip(
    cur_rgba: &[u8],
    prev_rgba: &[u8],
    geom: CanvasBandGeom,
) -> Result<Option<SixelStrip>> {
    let row_bytes = frame_row_bytes(cur_rgba, geom)?;
    if row_bytes == 0 {
        return Ok(None);
    }
    let all = prev_rgba.len() != cur_rgba.len();
    let dirty = |r: &u16| {
        let s = usize::from(*r) * row_bytes;
        all || cur_rgba[s..s + row_bytes] != prev_rgba[s..s + row_bytes]
    };
    let (Some(first), Some(last)) = ((0..geom.rows).find(dirty), (0..geom.rows).rev().find(dirty))
    else {
        return Ok(None);
    };
    let band = sixel_band_rows(geom.cell_h);
    let row0 = (first / band) * band;
    let end = (u32::from(last + 1).div_ceil(u32::from(band)) * u32::from(band))
        .min(u32::from(geom.rows)) as u16;
    let rows = end - row0;
    let mut px_h = u32::from(rows) * u32::from(geom.cell_h);
    if end == geom.rows {
        px_h = px_h.min(compute_sixel_safe_pixel_height(rows, geom.cell_h));
    }
    Ok((px_h >= 6).then_some(SixelStrip { row0, rows, px_h }))
}

/// Dirty rows as separate strips, each widened to whole Sixel bands ([`sixel_band_rows`]).
/// Dirty bands separated by at most one clean band share a strip, which repaints that clean band
/// instead of starting another `DCS q` with its own palette. A `prev_rgba` of another size makes
/// one strip of the whole canvas. Strips shorter than one 6-pixel band are omitted.
///
/// `Err` when `cur_rgba` is not `geom.px_w * geom.rows * geom.cell_h * 4` bytes.
pub fn compute_dirty_sixel_strips(
    cur_rgba: &[u8],
    prev_rgba: &[u8],
    geom: CanvasBandGeom,
) -> Result<Vec<SixelStrip>> {
    let row_bytes = frame_row_bytes(cur_rgba, geom)?;
    if row_bytes == 0 {
        return Ok(Vec::new());
    }
    let mut spans: Vec<(u16, u16)> = Vec::new();
    if prev_rgba.len() != cur_rgba.len() {
        spans.push((0, geom.rows));
    } else {
        let band = sixel_band_rows(geom.cell_h);
        for b_start in (0..geom.rows).step_by(usize::from(band)) {
            let b_end = b_start.saturating_add(band).min(geom.rows);
            let span = usize::from(b_start) * row_bytes..usize::from(b_end) * row_bytes;
            if cur_rgba[span.clone()] == prev_rgba[span] {
                continue;
            }
            match spans.last_mut() {
                Some((_, end)) if b_start <= end.saturating_add(band) => *end = b_end,
                _ => spans.push((b_start, b_end)),
            }
        }
    }
    let strips = spans.into_iter().map(|(row0, end)| {
        let rows = end - row0;
        let mut px_h = u32::from(rows) * u32::from(geom.cell_h);
        if end == geom.rows {
            px_h = px_h.min(compute_sixel_safe_pixel_height(rows, geom.cell_h));
        }
        SixelStrip { row0, rows, px_h }
    });
    Ok(strips.filter(|strip| strip.px_h >= 6).collect())
}

/// Writes `strip` of `cur_rgba` as Sixel at its terminal position (`CSI row;col H` + `DCS q`)
/// and records exactly those rows in `prev_rgba`. Returns the byte length of the Sixel payload
/// (the cursor move is not counted).
///
/// `Err` when `cur_rgba` does not match `geom` or `strip` does not lie inside it.
pub fn emit_sixel_strip<W: io::Write>(
    out: &mut W,
    cur_rgba: &[u8],
    prev_rgba: &mut Vec<u8>,
    geom: CanvasBandGeom,
    strip: SixelStrip,
) -> Result<usize> {
    emit_sixel_strip_with_passthrough(out, cur_rgba, prev_rgba, geom, strip, false)
}

/// Writes a strip with pane-local cursor positions and independently decodable Sixel
/// commands. Returns payload bytes including wrappers, excluding cursor movements.
/// A failed write leaves the entire strip dirty for the next frame.
pub fn emit_sixel_strip_with_passthrough<W: io::Write>(
    out: &mut W,
    cur_rgba: &[u8],
    prev_rgba: &mut Vec<u8>,
    geom: CanvasBandGeom,
    strip: SixelStrip,
    tmux_passthrough: bool,
) -> Result<usize> {
    let mut scratch = SixelScratch::default();
    emit_sixel_strip_with_scratch(
        out,
        cur_rgba,
        prev_rgba,
        geom,
        strip,
        tmux_passthrough,
        &mut scratch,
    )
}

/// Buffers reused by [`emit_sixel_strip_with_scratch`], so a canvas repainted every frame stops
/// allocating once they have grown. `SixelScratch::default()` allocates nothing.
#[derive(Debug, Default)]
pub struct SixelScratch {
    exact_map: HashMap<u32, u8>,
    palette: Vec<Rgb>,
    indexed: Vec<u8>,
    counts: HashMap<Rgb, u32>,
    fills: Vec<(Reverse<u32>, Rgb)>,
    direct: HashMap<Rgb, u8>,
    /// Nearest-color cache, allocated when a strip first has more than 256 colors.
    lut: Vec<i16>,
    cut: MedianCut,
    enc: SixelEncoder,
    tiles: Vec<(u32, u32, u32, u32)>,
}

/// Median-cut buffers. The histogram is allocated on first use and left zeroed after each run.
#[derive(Debug, Default)]
struct MedianCut {
    hist_count: Vec<u32>,
    hist_r: Vec<u64>,
    hist_g: Vec<u64>,
    hist_b: Vec<u64>,
    buckets: Vec<ColorBucket>,
    boxes: Vec<(usize, usize)>,
}

/// Band encoder buffers. `band_masks` is all zero between calls: each band clears what it set.
#[derive(Debug, Default)]
struct SixelEncoder {
    band_colors: Vec<u8>,
    band_masks: Vec<u8>,
    out: String,
}

/// [`emit_sixel_strip_with_passthrough`] that quantizes and encodes in `scratch`; the output does
/// not depend on what `scratch` held before. `prev_rgba` takes the strip's rows, including any
/// below `strip.px_h`, only after every write succeeded, so a failed strip stays dirty.
pub fn emit_sixel_strip_with_scratch<W: io::Write>(
    out: &mut W,
    cur_rgba: &[u8],
    prev_rgba: &mut Vec<u8>,
    geom: CanvasBandGeom,
    strip: SixelStrip,
    tmux_passthrough: bool,
    scratch: &mut SixelScratch,
) -> Result<usize> {
    let row_bytes = frame_row_bytes(cur_rgba, geom)?;
    let strip_px_h = u32::from(strip.rows) * u32::from(geom.cell_h);
    ensure!(
        u32::from(strip.row0) + u32::from(strip.rows) <= u32::from(geom.rows)
            && (1..=strip_px_h).contains(&strip.px_h),
        "{strip:?} does not lie inside {geom:?}"
    );
    let start = usize::from(strip.row0) * row_bytes;
    let end = start + usize::from(strip.rows) * row_bytes;
    let pixels = &cur_rgba[start..end];
    // Fit the full tail of an unaligned canvas into its last complete bands.
    let fitted;
    let pixels = if strip.px_h < strip_px_h {
        let stride = row_bytes / usize::from(geom.cell_h);
        fitted = (0..strip.px_h)
            .flat_map(|y| {
                let src =
                    u64::from(y) * u64::from(strip_px_h - 1) / u64::from((strip.px_h - 1).max(1));
                let at = src as usize * stride;
                &pixels[at..at + stride]
            })
            .copied()
            .collect::<Vec<_>>();
        &fitted
    } else {
        pixels
    };
    quantize_canvas_strip(pixels, scratch);
    let written = if tmux_passthrough || std::env::var_os("TMUX").is_some_and(|v| !v.is_empty()) {
        emit_tmux_sixel(out, geom, strip, tmux_passthrough, scratch)?
    } else {
        let w = geom.px_w as usize;
        let rect = (0, 0, w, strip.px_h as usize);
        let s = scratch;
        encode_sixel_indexed_slice_with_scratch(&s.palette, &s.indexed, w, rect, &mut s.enc);
        out.write_all(geom.cursor_to_row(strip.row0).as_bytes())?;
        out.write_all(s.enc.out.as_bytes())?;
        s.enc.out.len()
    };
    // A `prev_rgba` of another size only happens with a strip that spans the whole canvas.
    prev_rgba.resize(cur_rgba.len(), 0);
    prev_rgba[start..end].copy_from_slice(&cur_rgba[start..end]);
    Ok(written)
}

fn emit_tmux_sixel(
    out: &mut impl io::Write,
    geom: CanvasBandGeom,
    strip: SixelStrip,
    passthrough: bool,
    s: &mut SixelScratch,
) -> Result<usize> {
    // Keep the same palette across tiles. Each Sixel contains exactly two ESC bytes.
    let overhead = if passthrough {
        b"\x1bPtmux;\x1b\\".len() + 2
    } else {
        0
    };
    let band_h = u32::from(sixel_band_rows(geom.cell_h)) * u32::from(geom.cell_h);
    s.tiles.clear();
    s.tiles.push((0, strip.px_h, 0, geom.px_w));
    let mut written = 0;
    while let Some((y, h, x, w)) = s.tiles.pop() {
        let rect = (x as usize, y as usize, w as usize, h as usize);
        let full_w = geom.px_w as usize;
        encode_sixel_indexed_slice_with_scratch(&s.palette, &s.indexed, full_w, rect, &mut s.enc);
        let sixel = &s.enc.out;
        if sixel.len() + overhead > 512 * 1024 {
            // Split at a common cell and six-pixel boundary. A very wide single
            // band can still exceed the budget, so divide it at a column instead.
            if h > band_h {
                let cut = (h / 2 / band_h).max(1) * band_h;
                s.tiles.push((y + cut, h - cut, x, w));
                s.tiles.push((y, cut, x, w));
            } else {
                let cols = u32::from(geom.cols);
                ensure!(
                    cols > 0 && geom.px_w.is_multiple_of(cols),
                    "cannot split Sixel at column boundary"
                );
                let cell_w = geom.px_w / cols;
                ensure!(w > cell_w, "Sixel cell band exceeds tmux buffer");
                let cut = w / cell_w / 2 * cell_w;
                s.tiles.push((y, h, x + cut, w - cut));
                s.tiles.push((y, h, x, cut));
            }
            continue;
        }
        let row = u32::from(geom.origin_row) + u32::from(strip.row0) + y / u32::from(geom.cell_h);
        let col = u32::from(geom.origin_col)
            + if x == 0 {
                0
            } else {
                x / (geom.px_w / u32::from(geom.cols))
            };
        write!(out, "\x1b[{};{}H", row + 1, col + 1)?;
        write_tmux_passthrough(out, sixel.as_bytes(), passthrough)?;
        written += sixel.len() + overhead;
    }
    Ok(written)
}

fn frame_row_bytes(cur_rgba: &[u8], geom: CanvasBandGeom) -> Result<usize> {
    geom.row_bytes_for(cur_rgba.len()).with_context(|| {
        format!(
            "RGBA frame of {} bytes does not match {geom:?}",
            cur_rgba.len()
        )
    })
}

pub(crate) fn encode_sixel_indexed_slice(
    palette: &[(u8, u8, u8)],
    indexed: &[u8],
    full_w: usize,
    x0: usize,
    y0: usize,
    crop_w: usize,
    crop_h: usize,
) -> String {
    let mut enc = SixelEncoder::default();
    let rect = (x0, y0, crop_w, crop_h);
    encode_sixel_indexed_slice_with_scratch(palette, indexed, full_w, rect, &mut enc);
    enc.out
}

/// Encodes the `(x0, y0, crop_w, crop_h)` crop of `indexed` into `enc.out`.
fn encode_sixel_indexed_slice_with_scratch(
    palette: &[Rgb],
    indexed: &[u8],
    full_w: usize,
    (x0, y0, crop_w, crop_h): (usize, usize, usize, usize),
    enc: &mut SixelEncoder,
) {
    let out = &mut enc.out;
    out.clear();
    if crop_w == 0 || crop_h == 0 || full_w == 0 || palette.is_empty() {
        out.push_str("\x1bP0;1;q\"1;1;0;0\x1b\\");
        return;
    }

    out.reserve(crop_w * crop_h / 2 + palette.len() * 16 + 32);
    let _ = write!(out, "\x1bP0;1;q\"1;1;{crop_w};{crop_h}");

    for (idx, &(r, g, b)) in palette.iter().enumerate() {
        let r_pct = (r as u32 * 100 + 127) / 255;
        let g_pct = (g as u32 * 100 + 127) / 255;
        let b_pct = (b as u32 * 100 + 127) / 255;
        let _ = write!(out, "#{idx};2;{r_pct};{g_pct};{b_pct}");
    }

    let mut color_seen = [false; 256];
    let mut min_x = [usize::MAX; 256];
    let mut max_x = [0usize; 256];
    let band_colors = &mut enc.band_colors;
    let band_masks = &mut enc.band_masks;
    // Every band clears the bits it set, so only growth needs zeroing.
    let masks_len = palette.len() * crop_w;
    if band_masks.len() < masks_len {
        band_masks.resize(masks_len, 0);
    }

    for band_y in (0..crop_h).step_by(6) {
        band_colors.clear();
        let band_h = (crop_h - band_y).min(6);

        for dy in 0..band_h {
            let bit = 1u8 << dy;
            let row_offset = (y0 + band_y + dy) * full_w + x0;
            let row = &indexed[row_offset..row_offset + crop_w];
            for (x, &c) in row.iter().enumerate() {
                let ci = c as usize;
                if !color_seen[ci] {
                    color_seen[ci] = true;
                    min_x[ci] = x;
                    max_x[ci] = x;
                    band_colors.push(c);
                } else {
                    if x < min_x[ci] {
                        min_x[ci] = x;
                    }
                    if x > max_x[ci] {
                        max_x[ci] = x;
                    }
                }
                band_masks[ci * crop_w + x] |= bit;
            }
        }

        for (ci, &color_idx) in band_colors.iter().enumerate() {
            if ci > 0 {
                out.push('$');
            }
            out.push('#');
            push_usize_ascii(out, color_idx as usize);

            let c_idx = color_idx as usize;
            let mask_start = c_idx * crop_w;
            let end = max_x[c_idx] + 1;
            // Columns before `min_x` are empty: emit their run without scanning them, exactly as
            // `write_sixel_rle` would.
            let lead = min_x[c_idx];
            if lead >= 4 {
                out.push('!');
                push_usize_ascii(out, lead);
                out.push('?');
            } else {
                for _ in 0..lead {
                    out.push('?');
                }
            }
            write_sixel_rle(&band_masks[mask_start + lead..mask_start + end], out);
        }

        for &c in band_colors.iter() {
            let ci = c as usize;
            color_seen[ci] = false;
            let start = ci * crop_w;
            band_masks[start + min_x[ci]..=start + max_x[ci]].fill(0);
            min_x[ci] = usize::MAX;
            max_x[ci] = 0;
        }

        if band_y + 6 < crop_h {
            out.push('-');
        }
    }

    out.push_str("\x1b\\");
}

#[inline]
fn push_usize_ascii(out: &mut String, mut n: usize) {
    if n < 10 {
        out.push((b'0' + n as u8) as char);
        return;
    }
    let mut buf = [0u8; 20];
    let mut pos = buf.len();
    while n > 0 {
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    // SAFETY: digits '0'..'9' are valid ASCII/UTF-8.
    out.push_str(unsafe { std::str::from_utf8_unchecked(&buf[pos..]) });
}

fn write_sixel_rle(masks: &[u8], out: &mut String) {
    let len = masks.len();
    let mut i = 0;
    while i < len {
        let bits = masks[i];
        let mut run_len = 1usize;
        while i + run_len < len && masks[i + run_len] == bits {
            run_len += 1;
        }
        let ch = (bits + 63) as char;
        if run_len >= 4 {
            out.push('!');
            push_usize_ascii(out, run_len);
            out.push(ch);
        } else {
            for _ in 0..run_len {
                out.push(ch);
            }
        }
        i += run_len;
    }
}

type Rgb = (u8, u8, u8);
const HIST_LEN: usize = 32_768;

#[derive(Debug, Clone, Copy)]
struct ColorBucket {
    r_avg: u8,
    g_avg: u8,
    b_avg: u8,
    count: u32,
    sum_r: u64,
    sum_g: u64,
    sum_b: u64,
}

pub(crate) fn quantize_rgba_to_256(
    flat_rgba: &[u8],
    width: usize,
    height: usize,
) -> (Vec<(u8, u8, u8)>, Vec<u8>) {
    let (palette, indexed, _) = quantize_rgba_to_256_with_stats(flat_rgba, width, height);
    (palette, indexed)
}

/// Lossless path: fills `s.palette` in first-seen order and `s.indexed` when the first
/// `pixel_count` pixels use at most 256 distinct RGB colors; `false`, both left empty, otherwise.
fn exact_palette(flat_rgba: &[u8], pixel_count: usize, s: &mut SixelScratch) -> bool {
    s.exact_map.clear();
    s.palette.clear();
    s.indexed.clear();
    // Keys are 24-bit, so the first pixel always misses this one-entry cache.
    let (mut last_key, mut last_idx) = (u32::MAX, 0);
    for px in flat_rgba.as_chunks::<4>().0.iter().take(pixel_count) {
        let key = ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32);
        if key != last_key {
            last_idx = if let Some(&idx) = s.exact_map.get(&key) {
                idx
            } else if s.palette.len() < 256 {
                let idx = s.palette.len() as u8;
                s.exact_map.insert(key, idx);
                s.palette.push((px[0], px[1], px[2]));
                idx
            } else {
                s.palette.clear();
                s.indexed.clear();
                return false;
            };
            last_key = key;
        }
        s.indexed.push(last_idx);
    }
    true
}

/// Quantizes one canvas strip into `s.palette` and `s.indexed`.
fn quantize_canvas_strip(rgba: &[u8], s: &mut SixelScratch) {
    let pixels = rgba.as_chunks::<4>().0;
    if exact_palette(rgba, pixels.len(), s) {
        return;
    }

    let runs = || pixels.chunk_by(|a, b| a[..3] == b[..3]);
    let percent = |v: u8| (100 * v as usize + 127) / 255;
    let mut grays = [false; 101];
    s.counts.clear();
    for run in runs() {
        let [r, g, b, _] = run[0];
        if r == g && g == b {
            grays[percent(r)] = true;
        } else {
            *s.counts.entry((r, g, b)).or_default() += run.len() as u32;
        }
    }

    // Reserve common fills before grouping nearby shades of the same toolbar.
    let threshold = pixels.len().div_ceil(256);
    s.fills.clear();
    s.fills.extend(
        s.counts
            .iter()
            .filter(|&(_, &n)| n as usize >= threshold)
            .map(|(&rgb, &n)| (Reverse(n), rgb)),
    );
    s.fills.sort_unstable();
    // `exact_palette` left `palette` and `indexed` empty.
    s.direct.clear();
    for &(_, rgb) in s.fills.iter().take(64) {
        s.counts.remove(&rgb);
        s.direct.insert(rgb, s.palette.len() as u8);
        s.palette.push(rgb);
    }

    let mut gray_index = [0; 101];
    for (p, present) in grays.into_iter().enumerate() {
        if present {
            gray_index[p] = s.palette.len() as u8;
            let v = ((p * 255 + 50) / 100) as u8;
            s.palette.push((v, v, v));
        }
    }

    // Pure grays and flat fills have already been removed from the histogram.
    let mut slate = [[0u64; 4]; 51];
    s.counts.retain(|&(r, g, b), &mut n| {
        if r <= g && g <= b && b - r <= 31 {
            let y = (54 * r as usize + 183 * g as usize + 19 * b as usize + 128) >> 8;
            let bucket = &mut slate[(50 * y + 127) / 255];
            for (sum, value) in bucket.iter_mut().zip([r, g, b, 1]) {
                *sum += value as u64 * n as u64;
            }
            false
        } else {
            true
        }
    });
    for [r, g, b, n] in slate.into_iter().filter(|bucket| bucket[3] > 0) {
        s.palette
            .push(((r / n) as u8, (g / n) as u8, (b / n) as u8));
    }
    if !s.counts.is_empty() {
        let slots = 256 - s.palette.len();
        median_cut(s.counts.drain(), slots, &mut s.cut, &mut s.palette);
    }

    // Map each run independently so quantization errors never spread to adjacent pixels.
    if s.lut.is_empty() {
        s.lut.resize(HIST_LEN, -1);
    } else {
        s.lut.fill(-1);
    }
    let mut lut_populated = 0;
    let mut used = [false; 256];
    for run in runs() {
        let [r, g, b, _] = run[0];
        let rgb = (r, g, b);
        let idx = if r == g && g == b {
            gray_index[percent(r)]
        } else if let Some(&index) = s.direct.get(&rgb) {
            index
        } else {
            find_nearest(&s.palette, rgb, &mut s.lut, &mut lut_populated)
        };
        used[idx as usize] = true;
        s.indexed.resize(s.indexed.len() + run.len(), idx);
    }
    compact_palette(&mut s.palette, &used, &mut s.indexed);
}

/// Appends at most `slots` median-cut colors of `hist` to `palette`, reusing `cut`.
fn median_cut(
    hist: impl Iterator<Item = (Rgb, u32)>,
    slots: usize,
    cut: &mut MedianCut,
    palette: &mut Vec<Rgb>,
) {
    let MedianCut {
        hist_count,
        hist_r,
        hist_g,
        hist_b,
        buckets,
        boxes,
    } = cut;
    // Flat 32K (5-5-5) RGB histogram for median-cut over > 256 distinct colors (zero SipHash),
    // allocated on first use. The bucket scan below hands it back zeroed.
    if hist_count.is_empty() {
        hist_count.resize(HIST_LEN, 0);
        hist_r.resize(HIST_LEN, 0);
        hist_g.resize(HIST_LEN, 0);
        hist_b.resize(HIST_LEN, 0);
    }

    for ((r, g, b), count) in hist {
        let qkey = ((r as usize >> 3) << 10) | ((g as usize >> 3) << 5) | (b as usize >> 3);
        hist_count[qkey] += count;
        hist_r[qkey] += r as u64 * count as u64;
        hist_g[qkey] += g as u64 * count as u64;
        hist_b[qkey] += b as u64 * count as u64;
    }

    buckets.clear();
    for qkey in 0..HIST_LEN {
        let count = std::mem::take(&mut hist_count[qkey]);
        if count == 0 {
            continue;
        }
        let c = count as u64;
        let sum_r = std::mem::take(&mut hist_r[qkey]);
        let sum_g = std::mem::take(&mut hist_g[qkey]);
        let sum_b = std::mem::take(&mut hist_b[qkey]);
        buckets.push(ColorBucket {
            r_avg: (sum_r / c) as u8,
            g_avg: (sum_g / c) as u8,
            b_avg: (sum_b / c) as u8,
            count,
            sum_r,
            sum_g,
            sum_b,
        });
    }

    boxes.clear();
    boxes.push((0, buckets.len()));

    while boxes.len() < slots {
        let mut best_box_idx = None;
        let mut best_score = 0u64;
        let mut best_channel = 0u8;

        for (bi, &(start, end)) in boxes.iter().enumerate() {
            if end - start <= 1 {
                continue;
            }
            let (mut min_r, mut max_r) = (u8::MAX, u8::MIN);
            let (mut min_g, mut max_g) = (u8::MAX, u8::MIN);
            let (mut min_b, mut max_b) = (u8::MAX, u8::MIN);
            let mut pop = 0u64;

            for b in &buckets[start..end] {
                min_r = min_r.min(b.r_avg);
                max_r = max_r.max(b.r_avg);
                min_g = min_g.min(b.g_avg);
                max_g = max_g.max(b.g_avg);
                min_b = min_b.min(b.b_avg);
                max_b = max_b.max(b.b_avg);
                pop += b.count as u64;
            }

            let span_r = (max_r - min_r) as u64 * 2;
            let span_g = (max_g - min_g) as u64 * 4;
            let span_b = (max_b - min_b) as u64 * 3;
            let (channel, weighted_span) = if span_g >= span_r && span_g >= span_b {
                (1u8, span_g)
            } else if span_b >= span_r {
                (2u8, span_b)
            } else {
                (0u8, span_r)
            };

            let sqrt_pop = (pop as f64).sqrt().ceil() as u64;
            let score = weighted_span.saturating_mul(sqrt_pop);
            if score > best_score {
                best_score = score;
                best_box_idx = Some(bi);
                best_channel = channel;
            }
        }

        let Some(bi) = best_box_idx else {
            break;
        };
        let (start, end) = boxes[bi];
        let slice = &mut buckets[start..end];
        match best_channel {
            0 => slice.sort_unstable_by_key(|b| b.r_avg),
            1 => slice.sort_unstable_by_key(|b| b.g_avg),
            _ => slice.sort_unstable_by_key(|b| b.b_avg),
        }

        let total_pop: u64 = slice.iter().map(|b| b.count as u64).sum();
        let half_pop = total_pop / 2;
        let mut accum = 0u64;
        // If the last bucket holds the median, isolate it instead of peeling
        // off one low-frequency color per split.
        let mut split_rel = slice.len() - 1;
        for (idx, b) in slice.iter().enumerate() {
            accum += b.count as u64;
            if accum >= half_pop && idx + 1 < slice.len() {
                split_rel = (idx + 1).max(1);
                break;
            }
        }
        let mid = start + split_rel;
        boxes[bi] = (start, mid);
        boxes.push((mid, end));
    }

    palette.extend(boxes.iter().map(|&(start, end)| {
        let mut cnt = 0u64;
        let mut sr = 0u64;
        let mut sg = 0u64;
        let mut sb = 0u64;
        for b in &buckets[start..end] {
            cnt += b.count as u64;
            sr += b.sum_r;
            sg += b.sum_g;
            sb += b.sum_b;
        }
        (
            sr.checked_div(cnt).unwrap_or(0) as u8,
            sg.checked_div(cnt).unwrap_or(0) as u8,
            sb.checked_div(cnt).unwrap_or(0) as u8,
        )
    }));
}

fn find_nearest(raw_palette: &[Rgb], (r, g, b): Rgb, lut: &mut [i16], populated: &mut usize) -> u8 {
    let r5 = (r as usize) >> 3;
    let g5 = (g as usize) >> 3;
    let b5 = (b as usize) >> 3;
    let key = (r5 << 10) | (g5 << 5) | b5;
    let cached = lut[key];
    if cached >= 0 {
        return cached as u8;
    }
    let cr = ((r5 << 3) | (r5 >> 2)) as u8;
    let cg = ((g5 << 3) | (g5 >> 2)) as u8;
    let cb = ((b5 << 3) | (b5 >> 2)) as u8;
    let mut best_idx = 0u8;
    let mut best_dist = u32::MAX;
    for (pi, &(pr, pg, pb)) in raw_palette.iter().enumerate() {
        let dist = redmean_dist_sq(cr, cg, cb, pr, pg, pb);
        if dist < best_dist {
            best_dist = dist;
            best_idx = pi as u8;
            if dist == 0 {
                break;
            }
        }
    }
    lut[key] = best_idx as i16;
    *populated += 1;
    best_idx
}

pub(crate) fn quantize_rgba_to_256_with_stats(
    flat_rgba: &[u8],
    width: usize,
    height: usize,
) -> (Vec<Rgb>, Vec<u8>, usize) {
    let pixel_count = width.saturating_mul(height);
    let mut s = SixelScratch::default();
    if exact_palette(flat_rgba, pixel_count, &mut s) {
        return (s.palette, s.indexed, 0);
    }
    let hist = flat_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .take(pixel_count)
        .map(|&[r, g, b, _]| ((r, g, b), 1));
    median_cut(hist, 256, &mut s.cut, &mut s.palette);
    let mut raw_palette = s.palette;
    let mut indexed = vec![0; pixel_count];
    let mut lut = vec![-1i16; HIST_LEN];
    let mut lut_populated = 0usize;
    let mut used = vec![false; raw_palette.len()];
    let mut nearest = |rgb| find_nearest(&raw_palette, rgb, &mut lut, &mut lut_populated);

    #[inline(always)]
    fn apply_q4_err(orig: u8, err_q4: i16) -> u8 {
        let delta = if err_q4 >= 0 {
            (err_q4 + 8) >> 4
        } else {
            -((-err_q4 + 8) >> 4)
        };
        (orig as i16 + delta).clamp(0, 255) as u8
    }

    // Serpentine Floyd-Steinberg error diffusion in 2-row `i16` Q4 fixed-point (7/16, 3/16, 5/16, 1/16)
    // with [-48, 48] error clamp and flat-region dither suppression.
    let mut err_curr = vec![[0i16; 3]; width];
    let mut err_next = vec![[0i16; 3]; width];

    for y in 0..height {
        let row_base = y * width;
        let rtl = (y & 1) == 1;
        for step in 0..width {
            let x = if rtl { width - 1 - step } else { step };
            let off = (row_base + x) * 4;
            let orig_r = flat_rgba[off];
            let orig_g = flat_rgba[off + 1];
            let orig_b = flat_rgba[off + 2];

            let same_left = x > 0 && {
                let loff = (row_base + x - 1) * 4;
                flat_rgba[loff] == orig_r
                    && flat_rgba[loff + 1] == orig_g
                    && flat_rgba[loff + 2] == orig_b
            };
            let same_up = y > 0 && {
                let uoff = ((y - 1) * width + x) * 4;
                flat_rgba[uoff] == orig_r
                    && flat_rgba[uoff + 1] == orig_g
                    && flat_rgba[uoff + 2] == orig_b
            };
            let is_flat_neighbor = same_left || same_up;
            let [ec_r, ec_g, ec_b] = err_curr[x];

            // Flat-region guard: if pixel belongs to a solid UI panel whose color is already well
            // represented in the palette (Redmean dist <= 64), map directly without dither noise.
            let (idx, diffuse_err) = if is_flat_neighbor {
                let orig_idx = nearest((orig_r, orig_g, orig_b));
                let (pr, pg, pb) = raw_palette[orig_idx as usize];
                if redmean_dist_sq(orig_r, orig_g, orig_b, pr, pg, pb) <= 64 {
                    (orig_idx, None)
                } else {
                    let r = apply_q4_err(orig_r, ec_r);
                    let g = apply_q4_err(orig_g, ec_g);
                    let b = apply_q4_err(orig_b, ec_b);
                    let q_idx = if r == orig_r && g == orig_g && b == orig_b {
                        orig_idx
                    } else {
                        nearest((r, g, b))
                    };
                    let (qr, qg, qb) = raw_palette[q_idx as usize];
                    let er = (r as i16 - qr as i16).clamp(-48, 48);
                    let eg = (g as i16 - qg as i16).clamp(-48, 48);
                    let eb = (b as i16 - qb as i16).clamp(-48, 48);
                    let err = if er.abs() <= 3 && eg.abs() <= 3 && eb.abs() <= 3 {
                        None
                    } else {
                        Some([er, eg, eb])
                    };
                    (q_idx, err)
                }
            } else {
                let r = apply_q4_err(orig_r, ec_r);
                let g = apply_q4_err(orig_g, ec_g);
                let b = apply_q4_err(orig_b, ec_b);
                let q_idx = nearest((r, g, b));
                let (qr, qg, qb) = raw_palette[q_idx as usize];
                let er = (r as i16 - qr as i16).clamp(-48, 48);
                let eg = (g as i16 - qg as i16).clamp(-48, 48);
                let eb = (b as i16 - qb as i16).clamp(-48, 48);
                let err = if er.abs() <= 3 && eg.abs() <= 3 && eb.abs() <= 3 {
                    None
                } else {
                    Some([er, eg, eb])
                };
                (q_idx, err)
            };

            used[idx as usize] = true;
            indexed[row_base + x] = idx;

            if let Some([er, eg, eb]) = diffuse_err {
                if !rtl {
                    if x + 1 < width {
                        err_curr[x + 1][0] = err_curr[x + 1][0].saturating_add(er * 7);
                        err_curr[x + 1][1] = err_curr[x + 1][1].saturating_add(eg * 7);
                        err_curr[x + 1][2] = err_curr[x + 1][2].saturating_add(eb * 7);
                    }
                    if y + 1 < height {
                        if x > 0 {
                            err_next[x - 1][0] = err_next[x - 1][0].saturating_add(er * 3);
                            err_next[x - 1][1] = err_next[x - 1][1].saturating_add(eg * 3);
                            err_next[x - 1][2] = err_next[x - 1][2].saturating_add(eb * 3);
                        }
                        err_next[x][0] = err_next[x][0].saturating_add(er * 5);
                        err_next[x][1] = err_next[x][1].saturating_add(eg * 5);
                        err_next[x][2] = err_next[x][2].saturating_add(eb * 5);
                        if x + 1 < width {
                            err_next[x + 1][0] = err_next[x + 1][0].saturating_add(er);
                            err_next[x + 1][1] = err_next[x + 1][1].saturating_add(eg);
                            err_next[x + 1][2] = err_next[x + 1][2].saturating_add(eb);
                        }
                    }
                } else {
                    if x > 0 {
                        err_curr[x - 1][0] = err_curr[x - 1][0].saturating_add(er * 7);
                        err_curr[x - 1][1] = err_curr[x - 1][1].saturating_add(eg * 7);
                        err_curr[x - 1][2] = err_curr[x - 1][2].saturating_add(eb * 7);
                    }
                    if y + 1 < height {
                        if x + 1 < width {
                            err_next[x + 1][0] = err_next[x + 1][0].saturating_add(er * 3);
                            err_next[x + 1][1] = err_next[x + 1][1].saturating_add(eg * 3);
                            err_next[x + 1][2] = err_next[x + 1][2].saturating_add(eb * 3);
                        }
                        err_next[x][0] = err_next[x][0].saturating_add(er * 5);
                        err_next[x][1] = err_next[x][1].saturating_add(eg * 5);
                        err_next[x][2] = err_next[x][2].saturating_add(eb * 5);
                        if x > 0 {
                            err_next[x - 1][0] = err_next[x - 1][0].saturating_add(er);
                            err_next[x - 1][1] = err_next[x - 1][1].saturating_add(eg);
                            err_next[x - 1][2] = err_next[x - 1][2].saturating_add(eb);
                        }
                    }
                }
            }
        }
        std::mem::swap(&mut err_curr, &mut err_next);
        err_next.fill([0, 0, 0]);
    }

    let cache_len = lut_populated.min(MAX_QUANT_LOOKUP_CACHE);
    compact_palette(&mut raw_palette, &used, &mut indexed);
    (raw_palette, indexed, cache_len)
}

/// Drops unreferenced entries of a palette of at most 256 colors in place, so every emitted
/// `#idx;2;...` entry is actually referenced.
fn compact_palette(palette: &mut Vec<Rgb>, used: &[bool], indexed: &mut [u8]) {
    let mut remap = [0u8; 256];
    let mut kept = 0;
    for (old_idx, _) in used.iter().enumerate().filter(|&(_, &u)| u) {
        remap[old_idx] = kept as u8;
        palette[kept] = palette[old_idx];
        kept += 1;
    }
    if kept < palette.len() {
        palette.truncate(kept);
        for idx in indexed {
            *idx = remap[*idx as usize];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 rows of 12 px at column 3, row 2: a Sixel band ends on a row boundary every row.
    const GEOM: CanvasBandGeom = CanvasBandGeom {
        origin_col: 3,
        origin_row: 2,
        cols: 8,
        rows: 10,
        px_w: 16,
        cell_h: 12,
    };
    const ROW_BYTES: usize = 16 * 12 * 4;

    fn white(geom: CanvasBandGeom) -> Vec<u8> {
        vec![0xFF; geom.px_w as usize * usize::from(geom.rows) * usize::from(geom.cell_h) * 4]
    }

    #[test]
    fn sixel_band_rows_ends_bands_on_row_boundaries() {
        let rows: Vec<u16> = [0, 1, 2, 3, 6, 12, 16, 20, 21]
            .into_iter()
            .map(sixel_band_rows)
            .collect();
        assert_eq!(rows, [1, 6, 3, 2, 1, 1, 3, 3, 2]);
    }

    #[test]
    fn dirty_strip_rejects_mismatched_frames_without_panicking() {
        let cur = white(GEOM);
        assert!(compute_dirty_sixel_strip(&cur[1..], &cur, GEOM).is_err());
        let huge = CanvasBandGeom {
            px_w: u32::MAX,
            rows: u16::MAX,
            cell_h: u16::MAX,
            ..GEOM
        };
        assert!(compute_dirty_sixel_strip(&cur, &cur, huge).is_err());
        let strip = SixelStrip {
            row0: 0,
            rows: 1,
            px_h: 12,
        };
        let (mut out, mut prev) = (Vec::new(), Vec::new());
        assert!(emit_sixel_strip(&mut out, &cur[1..], &mut prev, GEOM, strip).is_err());
        for bad in [
            SixelStrip {
                row0: 9,
                rows: 2,
                px_h: 24,
            },
            SixelStrip {
                row0: 0,
                rows: 1,
                px_h: 18,
            },
            SixelStrip {
                row0: 0,
                rows: 1,
                px_h: 0,
            },
        ] {
            assert!(emit_sixel_strip(&mut out, &cur, &mut prev, GEOM, bad).is_err());
        }
        assert!(out.is_empty() && prev.is_empty());
        // An empty canvas is a clean no-op.
        let empty = CanvasBandGeom { rows: 0, ..GEOM };
        assert_eq!(compute_dirty_sixel_strip(&[], &[], empty).unwrap(), None);
    }

    #[test]
    fn dirty_strip_is_widened_to_whole_sixel_bands() {
        // 20 px cells: a band boundary falls on a row boundary every 3 rows.
        let geom = CanvasBandGeom { cell_h: 20, ..GEOM };
        let row_bytes = 16 * 20 * 4;
        let prev = white(geom);
        assert_eq!(compute_dirty_sixel_strip(&prev, &prev, geom).unwrap(), None);
        // First frame: every row, floored to 6 px so the last band stays inside the canvas.
        let full = compute_dirty_sixel_strip(&prev, &[], geom).unwrap();
        assert_eq!(
            full,
            Some(SixelStrip {
                row0: 0,
                rows: 10,
                px_h: 198
            })
        );

        let mut cur = prev.clone();
        cur[4 * row_bytes + 8] = 0;
        let strip = compute_dirty_sixel_strip(&cur, &prev, geom).unwrap();
        assert_eq!(
            strip,
            Some(SixelStrip {
                row0: 3,
                rows: 3,
                px_h: 60
            })
        );
        assert_eq!(strip.map(|s| s.px_h % 6), Some(0));

        // Rows 4 and 7 dirty: bands 3..6 and 6..9.
        cur[7 * row_bytes] = 0;
        let strip = compute_dirty_sixel_strip(&cur, &prev, geom).unwrap();
        assert_eq!(
            strip,
            Some(SixelStrip {
                row0: 3,
                rows: 6,
                px_h: 120
            })
        );

        // The last row alone: one row of 20 px, of which 18 are encoded.
        let mut cur = prev.clone();
        cur[9 * row_bytes] = 0;
        let strip = compute_dirty_sixel_strip(&cur, &prev, geom).unwrap();
        assert_eq!(
            strip,
            Some(SixelStrip {
                row0: 9,
                rows: 1,
                px_h: 18
            })
        );

        // A canvas shorter than one Sixel band is skipped.
        let tiny = CanvasBandGeom {
            rows: 1,
            cell_h: 5,
            ..GEOM
        };
        assert_eq!(
            compute_dirty_sixel_strip(&white(tiny), &[], tiny).unwrap(),
            None
        );
    }

    #[test]
    fn emit_sixel_strip_positions_the_strip_and_records_its_rows() {
        let prev0 = white(GEOM);
        let mut cur = prev0.clone();
        cur[5 * ROW_BYTES..7 * ROW_BYTES].fill(0x20);
        let mut prev = prev0.clone();
        let strip = compute_dirty_sixel_strip(&cur, &prev, GEOM)
            .unwrap()
            .unwrap();
        assert_eq!(
            strip,
            SixelStrip {
                row0: 5,
                rows: 2,
                px_h: 24
            }
        );

        let mut out = Vec::new();
        let len = emit_sixel_strip(&mut out, &cur, &mut prev, GEOM, strip).unwrap();
        let out = String::from_utf8(out).unwrap();
        // 0-based origin (col 3, row 2) + canvas row 5 -> 1-based CUP row 8, column 4.
        let sixel = out.strip_prefix("\x1b[8;4H").expect("cursor position");
        assert_eq!(sixel.len(), len);
        assert_eq!(
            sixel,
            encode_sixel_rgba(&cur[5 * ROW_BYTES..7 * ROW_BYTES], 16, 24)
        );
        assert!(sixel.starts_with("\x1bP0;1;q\"1;1;16;24"));
        assert_eq!(prev, cur);
        assert_eq!(compute_dirty_sixel_strip(&cur, &prev, GEOM).unwrap(), None);

        // First frame: `prev` is resized and takes the whole canvas.
        let full = compute_dirty_sixel_strip(&cur, &[], GEOM).unwrap().unwrap();
        let (mut out, mut prev) = (Vec::new(), Vec::new());
        emit_sixel_strip(&mut out, &cur, &mut prev, GEOM, full).unwrap();
        assert!(out.starts_with(b"\x1b[3;4H\x1bP0;1;q\"1;1;16;120"));
        assert_eq!(prev, cur);
    }

    #[test]
    fn canvas_ramps_no_diffusion() {
        const W: usize = 512;
        let bg = [20, 23, 31, 255];
        let bar = [24, 28, 38, 255];
        let shade = [217, 217, 217, 255];
        let mut reference = Vec::new();
        // Two fills plus 254/255 grays straddle the exact-palette boundary.
        // Then add 512 photo colors to a single row and a full toolbar.
        for (levels, rows) in [(254, 1), (255, 1), (256, 1), (256, 4)] {
            let geom = CanvasBandGeom {
                px_w: W as u32,
                rows,
                cell_h: 6,
                ..GEOM
            };
            let mut cur = white(geom);
            for (i, px) in cur.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let x = i % W;
                let v = x.min(W - 1 - x).min(levels - 1) as u8;
                *px = match i / W {
                    0 => bg,
                    1 => bar,
                    2 => shade,
                    3 => [v, v, v, 255],
                    _ if levels < 256 => bg,
                    4 => bg.map(|c| c + ((255 - c) as u16 * v as u16 / 255) as u8),
                    5 => [x as u8, (x / 2) as u8, (x * 73) as u8, 255],
                    _ => bar,
                };
            }
            let strip = compute_dirty_sixel_strip(&cur, &[], geom).unwrap().unwrap();
            let mut out = Vec::new();
            emit_sixel_strip(&mut out, &cur, &mut Vec::new(), geom, strip).unwrap();
            let out = String::from_utf8(out).unwrap();
            let dcs = out.strip_prefix("\x1b[3;4H").unwrap();
            let pixels = decode_strip(dcs, W, strip.px_h as usize);
            if levels == 254 {
                assert_eq!(dcs, encode_sixel_rgba(&cur, W as u32, strip.px_h));
                reference.extend_from_slice(&pixels[..3 * W]);
                assert_ne!(pixels[0], pixels[W]);
                assert_eq!(pixels[2 * W], (85, 85, 85));
            }
            assert_eq!(&pixels[..3 * W], reference);
            for (row, color) in
                pixels
                    .as_chunks::<W>()
                    .0
                    .iter()
                    .zip([(8, 9, 12), (9, 11, 15), (85, 85, 85)])
            {
                assert!(row.iter().all(|&p| p == color));
            }
            for (x, &p) in pixels[3 * W..4 * W].iter().enumerate() {
                let v = x.min(W - 1 - x).min(levels - 1);
                let pct = ((100 * v + 127) / 255) as u8;
                assert_eq!(p, (pct, pct, pct));
            }
            // Symmetric light/dark masks must map identically in either direction.
            let mask = &pixels[4 * W..5 * W];
            assert!(mask.iter().eq(mask.iter().rev()));
        }

        // Both slate colors share a luma bin. A 3:1 population gives blue 102.
        let mut ramp: Vec<_> = (0..=255).flat_map(|v| [v, v, v, 255]).collect();
        ramp.resize(256 * 6 * 4, 255);
        ramp[1024..1036].copy_from_slice(&[80, 90, 100, 255].repeat(3));
        ramp[1036..1040].copy_from_slice(&[80, 90, 108, 255]);
        let pixels = decode_strip(&encode_canvas_strip(&ramp, 256, 6), 256, 6);
        assert_eq!(&pixels[256..260], &[(31, 35, 40); 4]);
    }

    fn encode_canvas_strip(rgba: &[u8], w: usize, h: usize) -> String {
        let mut s = SixelScratch::default();
        quantize_canvas_strip(rgba, &mut s);
        encode_sixel_indexed_slice(&s.palette, &s.indexed, w, 0, 0, w, h)
    }

    // Reconstruct the emitted percentage colors from palette definitions and six-bit RLE masks.
    fn decode_strip(dcs: &str, w: usize, h: usize) -> Vec<Rgb> {
        fn number(s: &mut &str) -> usize {
            let digits = s.bytes().take_while(u8::is_ascii_digit).count();
            let (num, rest) = s.split_at(digits);
            *s = rest;
            num.parse().unwrap()
        }
        let body = dcs
            .strip_prefix(&format!("\x1bP0;1;q\"1;1;{w};{h}#"))
            .unwrap()
            .strip_suffix("\x1b\\")
            .unwrap();
        let mut palette = Vec::new();
        let mut pixels = vec![None; w * h];
        let mut y = 0;
        for mut part in body.split('#') {
            let idx = number(&mut part);
            if let Some(def) = part.strip_prefix(";2;") {
                assert_eq!(idx, palette.len());
                let values: Vec<u8> = def.split(';').map(|v| v.parse().unwrap()).collect();
                palette.push((values[0], values[1], values[2]));
                continue;
            }
            let mut x = 0;
            while !part.is_empty() {
                if part == "$" || part == "-" {
                    y += if part == "-" { 6 } else { 0 };
                    break;
                }
                let count = if let Some(rest) = part.strip_prefix('!') {
                    part = rest;
                    number(&mut part)
                } else {
                    1
                };
                let mask = part.as_bytes()[0] - 63;
                part = &part[1..];
                assert!(x + count <= w && mask < 64);
                for dy in 0..6 {
                    if mask & (1 << dy) != 0 {
                        let start = (y + dy) * w + x;
                        for pixel in &mut pixels[start..start + count] {
                            assert!(pixel.replace(palette[idx]).is_none());
                        }
                    }
                }
                x += count;
            }
        }
        assert!(palette.len() <= 256);
        assert_eq!(y + 6, h);
        pixels.into_iter().map(Option::unwrap).collect()
    }

    #[test]
    fn dominant_white_is_not_merged_into_lavender() {
        let mut rgba = vec![255; 4096 * 4];
        for (i, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().take(512).enumerate() {
            pixel.copy_from_slice(&[i as u8, (i / 2) as u8, 190, 255]);
        }
        let (palette, indices) = quantize_rgba_to_256(&rgba, 64, 64);
        assert_eq!(palette[indices[4095] as usize], (255, 255, 255));
    }

    #[test]
    fn strip_tail_and_idle() {
        let mut seen = [false; 6];
        for cell_h in 16..=20 {
            for rows in 13..=18 {
                let geom = CanvasBandGeom {
                    rows,
                    cell_h,
                    ..GEOM
                };
                let h = usize::from(rows * cell_h);
                seen[h % 6] = true;
                let safe = h - h % 6;
                let mut prev = white(geom);
                let mut cur = prev.clone();
                for row in [7, rows - 1] {
                    let tail = row == rows - 1;
                    let y = if tail {
                        h - 1
                    } else {
                        usize::from(row * cell_h)
                    };
                    cur[y * 16 * 4] = 0;
                    let strip = compute_dirty_sixel_strip(&cur, &prev, geom)
                        .unwrap()
                        .unwrap();
                    let band = sixel_band_rows(cell_h);
                    assert_eq!(strip.row0, row / band * band);
                    assert_eq!(strip.rows, band.min(rows - strip.row0));
                    let top = usize::from(strip.row0 * cell_h);
                    assert_eq!(top % 6, 0);
                    let end = top + strip.px_h as usize;
                    assert_eq!(end, (top + usize::from(band * cell_h)).min(safe));
                    let mut out = Vec::new();
                    emit_sixel_strip(&mut out, &cur, &mut prev, geom, strip).unwrap();
                    let out = String::from_utf8(out).unwrap();
                    let dcs = out
                        .strip_prefix(&format!("\x1b[{};4H", strip.row0 + 3))
                        .unwrap();
                    let pixels = decode_strip(dcs, 16, end - top);
                    assert_eq!(pixels[(y.min(end - 1) - top) * 16], (0, 100, 100));
                    assert_eq!(prev, cur);
                    let mut idle = Vec::new();
                    if let Some(next) = compute_dirty_sixel_strip(&cur, &prev, geom).unwrap() {
                        emit_sixel_strip(&mut idle, &cur, &mut prev, geom, next).unwrap();
                    }
                    assert!(idle.is_empty());
                }
            }
        }
        assert!(seen.into_iter().all(|v| v));
    }

    #[test]
    fn test_sixel_floyd_steinberg_dithering_smooth_gradient_and_edge_dims() {
        let mut flat = Vec::with_capacity(32 * 16 * 4);
        for y in 0..16u32 {
            for x in 0..32u32 {
                flat.extend_from_slice(&[
                    (x * 8) as u8,
                    (y * 16) as u8,
                    ((x * 5 + y * 9) % 256) as u8,
                    255,
                ]);
            }
        }
        let (palette, indexed) = quantize_rgba_to_256(&flat, 32, 16);
        assert!(palette.len() <= 256 && palette.len() > 32);
        assert_eq!(indexed.len(), 32 * 16);
        assert!(indexed.iter().all(|&i| (i as usize) < palette.len()));

        for (w, h) in [(1usize, 1usize), (1, 8), (8, 1)] {
            let buf = vec![128u8; w * h * 4];
            let s = encode_sixel_rgba(&buf, w as u32, h as u32);
            assert!(s.starts_with("\x1bP0;1;q\"1;1;"));
            assert!(s.ends_with("\x1b\\"));
        }
    }

    #[test]
    fn test_sixel_preserves_ui_accent_suppresses_flat_dither_and_bounds_cache() {
        let w = 200usize;
        let h = 100usize;
        let mut flat = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let off = (y * w + x) * 4;
                let (r, g, b) = if y < 10 && x < 20 {
                    (0u8, 102u8, 255u8)
                } else if y < 10 && (20..40).contains(&x) {
                    (235u8, 30u8, 30u8)
                } else if y >= 92 && x < 40 {
                    (
                        ((x * 6) % 256) as u8,
                        (((y - 92) * 32) % 256) as u8,
                        (((x + y) * 7) % 256) as u8,
                    )
                } else {
                    (238u8, 238u8, 240u8)
                };
                flat[off] = r;
                flat[off + 1] = g;
                flat[off + 2] = b;
                flat[off + 3] = 255;
            }
        }

        let (palette, indexed, _cache_len) = quantize_rgba_to_256_with_stats(&flat, w, h);

        let min_blue_dist = palette
            .iter()
            .map(|&(r, g, b)| redmean_dist_sq(r, g, b, 0, 102, 255))
            .min()
            .unwrap();
        let min_red_dist = palette
            .iter()
            .map(|&(r, g, b)| redmean_dist_sq(r, g, b, 235, 30, 30))
            .min()
            .unwrap();
        assert!(
            min_blue_dist <= 1024,
            "blue UI accent lost from palette (min redmean_dist_sq={min_blue_dist})"
        );
        assert!(
            min_red_dist <= 1024,
            "red UI accent lost from palette (min redmean_dist_sq={min_red_dist})"
        );

        let ref_idx = indexed[20 * w + 50];
        for y in 15..85 {
            for x in 5..195 {
                assert_eq!(
                    indexed[y * w + x],
                    ref_idx,
                    "dither noise detected in flat panel at ({x}, {y})"
                );
            }
        }

        let gw = 200usize;
        let gh = 150usize;
        let mut grad = Vec::with_capacity(gw * gh * 4);
        for y in 0..gh {
            for x in 0..gw {
                grad.extend_from_slice(&[
                    ((x * 255) / gw) as u8,
                    ((y * 255) / gh) as u8,
                    (((x * 3 + y * 5) * 255) / (gw * 3 + gh * 5)) as u8,
                    255,
                ]);
            }
        }
        let (_gp, _gi, grad_cache_len) = quantize_rgba_to_256_with_stats(&grad, gw, gh);
        assert!(
            grad_cache_len <= MAX_QUANT_LOOKUP_CACHE,
            "lookup_cache exceeded cap: {grad_cache_len} > {MAX_QUANT_LOOKUP_CACHE}"
        );
    }

    #[test]
    fn dirty_strips_align_to_bands_and_floor_the_last_row() {
        // (cell_h, band rows, encoded pixels of a lone last row)
        for (cell_h, band, last_px) in [(17, 6, 12), (19, 6, 18), (20, 3, 18)] {
            let geom = CanvasBandGeom {
                rows: 13,
                cell_h,
                ..GEOM
            };
            let row_bytes = 16 * usize::from(cell_h) * 4;
            let prev = white(geom);
            assert_eq!(sixel_band_rows(cell_h), band);
            assert_eq!(compute_dirty_sixel_strips(&prev, &prev, geom).unwrap(), []);
            let dirty = |row: usize| {
                let mut cur = prev.clone();
                cur[row * row_bytes] = 0;
                compute_dirty_sixel_strips(&cur, &prev, geom).unwrap()
            };
            let last = SixelStrip {
                row0: 12,
                rows: 1,
                px_h: last_px,
            };
            assert_eq!(dirty(12), [last]);
            let inner = SixelStrip {
                row0: 6,
                rows: band,
                px_h: u32::from(band * cell_h),
            };
            assert_eq!(dirty(7), [inner]);
            // First frame: the whole canvas, floored to whole 6-pixel bands.
            let full = SixelStrip {
                row0: 0,
                rows: 13,
                px_h: u32::from(13 * cell_h) / 6 * 6,
            };
            assert_eq!(
                compute_dirty_sixel_strips(&prev, &[], geom).unwrap(),
                [full]
            );
        }
    }

    #[test]
    fn dirty_strips_merge_across_at_most_one_clean_band() {
        // 20 px cells: bands of rows 0..3, 3..6, 6..9, 9..12 and 12..13.
        let geom = CanvasBandGeom {
            rows: 13,
            cell_h: 20,
            ..GEOM
        };
        let row_bytes = 16 * 20 * 4;
        let prev = white(geom);
        let dirty = |rows: &[usize]| {
            let mut cur = prev.clone();
            for &row in rows {
                cur[row * row_bytes + 4] = 0;
            }
            compute_dirty_sixel_strips(&cur, &prev, geom).unwrap()
        };
        let strip = |row0, rows| SixelStrip {
            row0,
            rows,
            px_h: u32::from(rows) * 20,
        };
        assert_eq!(dirty(&[1, 4]), [strip(0, 6)]);
        assert_eq!(dirty(&[1, 7]), [strip(0, 9)]);
        assert_eq!(dirty(&[1, 10]), [strip(0, 3), strip(9, 3)]);
        let all = SixelStrip {
            row0: 0,
            rows: 13,
            px_h: 258,
        };
        assert_eq!(dirty(&[1, 7, 12]), [all]);
    }

    #[test]
    fn dirty_strips_edge_cases() {
        let cur = white(GEOM);
        assert!(compute_dirty_sixel_strips(&cur[1..], &cur, GEOM).is_err());
        let empty = CanvasBandGeom { rows: 0, ..GEOM };
        assert_eq!(compute_dirty_sixel_strips(&[], &[], empty).unwrap(), []);
        assert_eq!(compute_dirty_sixel_strips(&[], &[1], empty).unwrap(), []);
        let tiny = CanvasBandGeom {
            rows: 1,
            cell_h: 5,
            ..GEOM
        };
        assert_eq!(
            compute_dirty_sixel_strips(&white(tiny), &[], tiny).unwrap(),
            []
        );

        // One 6 px cell is one band; one pixel is less than a band.
        let cell = CanvasBandGeom {
            origin_col: 0,
            origin_row: 0,
            cols: 1,
            rows: 1,
            px_w: 8,
            cell_h: 6,
        };
        let one = SixelStrip {
            row0: 0,
            rows: 1,
            px_h: 6,
        };
        let mut cur = white(cell);
        assert_eq!(compute_dirty_sixel_strips(&cur, &[], cell).unwrap(), [one]);
        cur[0] = 0;
        assert_eq!(
            compute_dirty_sixel_strips(&cur, &white(cell), cell).unwrap(),
            [one]
        );
        let pixel = CanvasBandGeom {
            px_w: 1,
            cell_h: 1,
            ..cell
        };
        let black = [0, 0, 0, 255];
        assert_eq!(compute_dirty_sixel_strips(&black, &[], pixel).unwrap(), []);
        assert_eq!(
            compute_dirty_sixel_strips(&black, &[9; 4], pixel).unwrap(),
            []
        );
        assert_eq!(
            encode_sixel_rgba(&black, 1, 1),
            "\x1bP0;1;q\"1;1;1;1#0;2;0;0;0#0@\x1b\\"
        );
    }

    fn frame(geom: CanvasBandGeom, rgb: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        let w = geom.px_w as usize;
        let h = usize::from(geom.rows) * usize::from(geom.cell_h);
        (0..w * h)
            .flat_map(|i| {
                let [r, g, b] = rgb(i % w, i / w);
                [r, g, b, 255]
            })
            .collect()
    }

    /// Exactly `n` distinct colors, all different in red below 256.
    fn colors(n: usize) -> impl Fn(usize, usize) -> [u8; 3] {
        move |x, y| {
            let c = (x + y * 64) % n;
            [(c * 37) as u8, (c >> 2) as u8 ^ 0x55, (c * 11) as u8]
        }
    }

    #[test]
    fn reused_scratch_matches_a_fresh_one() {
        let geom = |px_w: u32, rows, cell_h| CanvasBandGeom {
            origin_col: 1,
            origin_row: 2,
            cols: (px_w / 8) as u16,
            rows,
            px_w,
            cell_h,
        };
        let mut seed = 7u32;
        let noise: Vec<u8> = (0..1024 * 240)
            .flat_map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let v = (seed >> 24) as u8;
                [v, 255 - v, v, 255]
            })
            .collect();
        let cases = [
            (geom(64, 2, 12), frame(geom(64, 2, 12), |_, _| [30, 60, 90])),
            (
                geom(256, 1, 12),
                frame(geom(256, 1, 12), |x, _| [x as u8; 3]),
            ),
            (
                geom(256, 1, 12),
                frame(geom(256, 1, 12), |x, y| match (x, y) {
                    (0, 0) => [200, 40, 90],
                    _ => [x as u8; 3],
                }),
            ),
            (geom(64, 2, 12), frame(geom(64, 2, 12), colors(256))),
            (geom(64, 2, 12), frame(geom(64, 2, 12), colors(257))),
            (
                geom(200, 3, 18),
                frame(geom(200, 3, 18), |x, y| {
                    if y < 10 {
                        [24, 28, 38]
                    } else if x % 50 == 0 {
                        [60, 70, 90]
                    } else if (x / 3 + y / 2) % 7 == 0 {
                        [(x * 5) as u8, 200, (y * 9) as u8]
                    } else {
                        [17, 20, 27]
                    }
                }),
            ),
            (geom(1024, 12, 20), noise),
        ];

        let mut scratch = SixelScratch::default();
        assert_eq!(scratch.enc.out.capacity() + scratch.lut.capacity(), 0);
        let mut split = false;
        // Forwards, then backwards, so each case follows buffers grown by another.
        for (geom, frame) in cases.iter().chain(cases.iter().rev()) {
            let strip = compute_dirty_sixel_strip(frame, &[], *geom)
                .unwrap()
                .unwrap();
            for tmux in [false, true] {
                let (mut fresh, mut reused) = (Vec::new(), Vec::new());
                let n = emit_sixel_strip_with_passthrough(
                    &mut fresh,
                    frame,
                    &mut Vec::new(),
                    *geom,
                    strip,
                    tmux,
                )
                .unwrap();
                let m = emit_sixel_strip_with_scratch(
                    &mut reused,
                    frame,
                    &mut Vec::new(),
                    *geom,
                    strip,
                    tmux,
                    &mut scratch,
                )
                .unwrap();
                assert!(n == m && fresh == reused, "{geom:?} tmux={tmux}");
                split |= tmux && fresh.windows(2).filter(|w| w == b"\x1b[").count() > 1;
            }
        }
        assert!(split, "no case crossed the 512 KiB tmux split");

        // Up to 256 colors never touch the nearest-color cache or the median-cut histogram.
        let mut fresh = SixelScratch::default();
        let (geom, solid) = &cases[0];
        let strip = compute_dirty_sixel_strip(solid, &[], *geom)
            .unwrap()
            .unwrap();
        let mut out = Vec::new();
        emit_sixel_strip_with_scratch(
            &mut out,
            solid,
            &mut Vec::new(),
            *geom,
            strip,
            false,
            &mut fresh,
        )
        .unwrap();
        assert_eq!(fresh.lut.capacity() + fresh.cut.hist_count.capacity(), 0);
        assert!(
            out.ends_with(b"\x1bP0;1;q\"1;1;64;24#0;2;12;24;35#0!64~-#0!64~-#0!64~-#0!64~\x1b\\")
        );
    }

    #[test]
    fn exact_palette_keeps_256_colors_and_rejects_257() {
        let geom = CanvasBandGeom {
            cols: 8,
            rows: 2,
            px_w: 64,
            ..GEOM
        };
        let mut s = SixelScratch::default();
        let exact = frame(geom, colors(256));
        assert!(exact_palette(&exact, 64 * 24, &mut s));
        let first_seen: Vec<Rgb> = (0..256).map(|c| colors(256)(c, 0).into()).collect();
        assert_eq!(s.palette, first_seen);
        assert!(s
            .indexed
            .iter()
            .enumerate()
            .all(|(i, &c)| c as usize == i % 256));
        let pixels = decode_strip(&encode_canvas_strip(&exact, 64, 24), 64, 24);
        let pct = |v: u8| ((v as u32 * 100 + 127) / 255) as u8;
        for (i, &p) in pixels.iter().enumerate() {
            let [r, g, b] = colors(256)(i % 64, i / 64);
            assert_eq!(p, (pct(r), pct(g), pct(b)));
        }

        assert!(!exact_palette(&frame(geom, colors(257)), 64 * 24, &mut s));
        assert!(s.palette.is_empty() && s.indexed.is_empty());
        quantize_canvas_strip(&frame(geom, colors(257)), &mut s);
        assert!(s.palette.len() <= 256 && s.indexed.len() == 64 * 24);
    }

    #[test]
    fn leading_empty_columns_are_one_run() {
        for lead in [0usize, 1, 3, 4, 20] {
            // White with one red column at `lead`.
            let mut px = [255u8; 4].repeat(32 * 6);
            for y in 0..6 {
                px[(y * 32 + lead) * 4 + 1..][..2].fill(0);
            }
            let sixel = encode_sixel_rgba(&px, 32, 6);
            assert!(!sixel.contains("!0?"), "{sixel}");
            let red = usize::from(lead > 0);
            let run = match lead {
                0 => String::new(),
                1..=3 => "?".repeat(lead),
                _ => format!("!{lead}?"),
            };
            assert!(sixel.contains(&format!("#{red}{run}~")), "{sixel}");
            for (i, &p) in decode_strip(&sixel, 32, 6).iter().enumerate() {
                let want = if i % 32 == lead {
                    (100, 0, 0)
                } else {
                    (100, 100, 100)
                };
                assert_eq!(p, want);
            }
        }
    }

    /// Accepts `.0` bytes, then fails every write that would go past them.
    struct FailAfter(usize);

    impl io::Write for FailAfter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(buf.len())
                .ok_or(io::ErrorKind::BrokenPipe)?;
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn emit_all(
        out: &mut impl io::Write,
        cur: &[u8],
        prev: &mut Vec<u8>,
        geom: CanvasBandGeom,
        strips: &[SixelStrip],
    ) -> Result<()> {
        let mut scratch = SixelScratch::default();
        for &strip in strips {
            emit_sixel_strip_with_scratch(out, cur, prev, geom, strip, false, &mut scratch)?;
        }
        Ok(())
    }

    #[test]
    fn a_failed_strip_stays_dirty_after_the_strips_before_it() {
        let prev0 = white(GEOM);
        let mut cur = prev0.clone();
        for row in [1, 4, 7] {
            cur[row * ROW_BYTES..][..ROW_BYTES / 2].fill(0x40);
        }
        let strip = |row0| SixelStrip {
            row0,
            rows: 1,
            px_h: 12,
        };
        let strips = compute_dirty_sixel_strips(&cur, &prev0, GEOM).unwrap();
        assert_eq!(strips, [strip(1), strip(4), strip(7)]);
        let mut first = Vec::new();
        emit_all(&mut first, &cur, &mut prev0.clone(), GEOM, &strips[..1]).unwrap();
        // Fail the middle strip at its cursor move, then at its Sixel.
        for budget in [first.len(), first.len() + GEOM.cursor_to_row(4).len()] {
            let mut prev = prev0.clone();
            let failed = emit_all(&mut FailAfter(budget), &cur, &mut prev, GEOM, &strips);
            assert!(failed.is_err());
            assert_eq!(prev[..2 * ROW_BYTES], cur[..2 * ROW_BYTES]);
            assert_eq!(prev[2 * ROW_BYTES..], prev0[2 * ROW_BYTES..]);
            let left = compute_dirty_sixel_strips(&cur, &prev, GEOM).unwrap();
            assert_eq!(left, [strip(4), strip(7)]);
            emit_all(&mut io::sink(), &cur, &mut prev, GEOM, &left).unwrap();
            assert_eq!(prev, cur);
        }
    }

    #[test]
    fn a_failed_last_strip_keeps_its_tail_dirty() {
        // 20 px cells over 13 rows: the last row encodes 18 of its 20 pixel rows.
        let geom = CanvasBandGeom {
            rows: 13,
            cell_h: 20,
            ..GEOM
        };
        let row_bytes = 16 * 20 * 4;
        let prev0 = white(geom);
        let mut cur = prev0.clone();
        cur[0] = 0;
        cur[12 * row_bytes..].fill(0x40);
        let last = SixelStrip {
            row0: 12,
            rows: 1,
            px_h: 18,
        };
        let first_strip = SixelStrip {
            row0: 0,
            rows: 3,
            px_h: 60,
        };
        let strips = compute_dirty_sixel_strips(&cur, &prev0, geom).unwrap();
        assert_eq!(strips, [first_strip, last]);

        let mut first = Vec::new();
        emit_all(&mut first, &cur, &mut prev0.clone(), geom, &[first_strip]).unwrap();
        let budget = first.len() + geom.cursor_to_row(12).len();
        let mut prev = prev0.clone();
        assert!(emit_all(&mut FailAfter(budget), &cur, &mut prev, geom, &strips).is_err());
        assert_eq!(prev[12 * row_bytes..], prev0[12 * row_bytes..]);
        assert_eq!(
            compute_dirty_sixel_strips(&cur, &prev, geom).unwrap(),
            [last]
        );
        // The retry fits the tail into the last band, so the next frame is clean.
        emit_all(&mut Vec::new(), &cur, &mut prev, geom, &[last]).unwrap();
        assert_eq!(prev, cur);
        assert_eq!(compute_dirty_sixel_strips(&cur, &prev, geom).unwrap(), []);
    }
}
