//! DEC VT340 / Windows Terminal Sixel (`DCS q`) quantizer and RLE band encoder.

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
    let row_bytes = frame_row_bytes(cur_rgba, geom)?;
    let strip_px_h = u32::from(strip.rows) * u32::from(geom.cell_h);
    ensure!(
        u32::from(strip.row0) + u32::from(strip.rows) <= u32::from(geom.rows)
            && (1..=strip_px_h).contains(&strip.px_h),
        "{strip:?} does not lie inside {geom:?}"
    );
    let start = usize::from(strip.row0) * row_bytes;
    // `px_h <= rows * cell_h`, so the encoded span ends inside the strip's rows.
    let encoded_end = start + (strip.px_h as usize) * (row_bytes / usize::from(geom.cell_h));
    let rgba = &cur_rgba[start..encoded_end];
    let written = if tmux_passthrough || std::env::var_os("TMUX").is_some_and(|v| !v.is_empty()) {
        emit_tmux_sixel(out, rgba, geom, strip, tmux_passthrough)?
    } else {
        let sixel = encode_canvas_strip(rgba, geom.px_w, strip.px_h);
        out.write_all(geom.cursor_to_row(strip.row0).as_bytes())?;
        out.write_all(sixel.as_bytes())?;
        sixel.len()
    };
    // A `prev_rgba` of another size only happens with a strip that spans the whole canvas.
    prev_rgba.resize(cur_rgba.len(), 0);
    let end = start + usize::from(strip.rows) * row_bytes;
    prev_rgba[start..end].copy_from_slice(&cur_rgba[start..end]);
    Ok(written)
}

fn emit_tmux_sixel(
    out: &mut impl io::Write,
    rgba: &[u8],
    geom: CanvasBandGeom,
    strip: SixelStrip,
    passthrough: bool,
) -> Result<usize> {
    // Keep the same palette across tiles. Each Sixel contains exactly two ESC bytes.
    let (palette, indexed) = quantize_canvas_strip(rgba);
    let overhead = if passthrough {
        b"\x1bPtmux;\x1b\\".len() + 2
    } else {
        0
    };
    let band_h = u32::from(sixel_band_rows(geom.cell_h)) * u32::from(geom.cell_h);
    let mut tiles = vec![(0, strip.px_h, 0, geom.px_w)];
    let mut written = 0;
    while let Some((y, h, x, w)) = tiles.pop() {
        let sixel = encode_sixel_indexed_slice(
            &palette,
            &indexed,
            geom.px_w as usize,
            x as usize,
            y as usize,
            w as usize,
            h as usize,
        );
        if sixel.len() + overhead > 512 * 1024 {
            // Split at a common cell and six-pixel boundary. A very wide single
            // band can still exceed the budget, so divide it at a column instead.
            if h > band_h {
                let cut = (h / 2 / band_h).max(1) * band_h;
                tiles.push((y + cut, h - cut, x, w));
                tiles.push((y, cut, x, w));
            } else {
                let cols = u32::from(geom.cols);
                ensure!(
                    cols > 0 && geom.px_w.is_multiple_of(cols),
                    "cannot split Sixel at column boundary"
                );
                let cell_w = geom.px_w / cols;
                ensure!(w > cell_w, "Sixel cell band exceeds tmux buffer");
                let cut = w / cell_w / 2 * cell_w;
                tiles.push((y, h, x + cut, w - cut));
                tiles.push((y, h, x, cut));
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
    if crop_w == 0 || crop_h == 0 || full_w == 0 || palette.is_empty() {
        return String::from("\x1bP0;1;q\"1;1;0;0\x1b\\");
    }

    let mut out = String::with_capacity(crop_w * crop_h / 2 + palette.len() * 16 + 32);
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
    let mut band_colors: Vec<u8> = Vec::with_capacity(palette.len().min(64));
    let mut band_masks = vec![0u8; palette.len().max(1) * crop_w];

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
            push_usize_ascii(&mut out, color_idx as usize);

            let c_idx = color_idx as usize;
            let mask_start = c_idx * crop_w;
            let end = max_x[c_idx] + 1;
            write_sixel_rle(&band_masks[mask_start..mask_start + end], &mut out);
        }

        for &c in &band_colors {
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
    out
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

#[derive(Clone, Copy)]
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

fn exact_palette(flat_rgba: &[u8], pixel_count: usize) -> Option<(Vec<Rgb>, Vec<u8>)> {
    // Fast lossless path when the image uses <= 256 distinct RGB colors.
    let mut exact_map: HashMap<u32, u8> = HashMap::with_capacity(256);
    let mut exact_palette: Vec<(u8, u8, u8)> = Vec::with_capacity(256);
    let mut indexed = Vec::with_capacity(pixel_count);

    for px in flat_rgba.as_chunks::<4>().0.iter().take(pixel_count) {
        let key = ((px[0] as u32) << 16) | ((px[1] as u32) << 8) | (px[2] as u32);
        if let Some(&idx) = exact_map.get(&key) {
            indexed.push(idx);
        } else if exact_palette.len() < 256 {
            let idx = exact_palette.len() as u8;
            exact_map.insert(key, idx);
            exact_palette.push((px[0], px[1], px[2]));
            indexed.push(idx);
        } else {
            return None;
        }
    }
    Some((exact_palette, indexed))
}

fn encode_canvas_strip(rgba: &[u8], width: u32, height: u32) -> String {
    let (w, h) = (width as usize, height as usize);
    let (palette, indexed) = quantize_canvas_strip(rgba);
    encode_sixel_indexed_slice(&palette, &indexed, w, 0, 0, w, h)
}

fn quantize_canvas_strip(rgba: &[u8]) -> (Vec<Rgb>, Vec<u8>) {
    let pixels = rgba.as_chunks::<4>().0;
    if let Some((palette, indexed)) = exact_palette(rgba, pixels.len()) {
        return (palette, indexed);
    }

    let runs = || pixels.chunk_by(|a, b| a[..3] == b[..3]);
    let percent = |v: u8| (100 * v as usize + 127) / 255;
    let mut grays = [false; 101];
    let mut counts = HashMap::<Rgb, u32>::new();
    for run in runs() {
        let [r, g, b, _] = run[0];
        if r == g && g == b {
            grays[percent(r)] = true;
        } else {
            *counts.entry((r, g, b)).or_default() += run.len() as u32;
        }
    }

    // Reserve common fills before grouping nearby shades of the same toolbar.
    let threshold = pixels.len().div_ceil(256);
    let mut fills: Vec<_> = counts
        .iter()
        .filter(|&(_, &n)| n as usize >= threshold)
        .map(|(&rgb, &n)| (std::cmp::Reverse(n), rgb))
        .collect();
    fills.sort_unstable();
    let mut palette = Vec::with_capacity(256);
    let mut direct = HashMap::new();
    for (_, rgb) in fills.into_iter().take(64) {
        counts.remove(&rgb);
        direct.insert(rgb, palette.len() as u8);
        palette.push(rgb);
    }

    let mut gray_index = [0; 101];
    for (p, present) in grays.into_iter().enumerate() {
        if present {
            gray_index[p] = palette.len() as u8;
            let v = ((p * 255 + 50) / 100) as u8;
            palette.push((v, v, v));
        }
    }

    // Pure grays and flat fills have already been removed from the histogram.
    let mut slate = [[0u64; 4]; 51];
    counts.retain(|&(r, g, b), &mut n| {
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
        palette.push(((r / n) as u8, (g / n) as u8, (b / n) as u8));
    }
    if !counts.is_empty() {
        palette.extend(median_cut(counts.into_iter(), 256 - palette.len()));
    }

    // Map each run independently so quantization errors never spread to adjacent pixels.
    let mut lut = vec![-1; HIST_LEN];
    let mut lut_populated = 0;
    let mut used = [false; 256];
    let mut indexed = Vec::with_capacity(pixels.len());
    for run in runs() {
        let [r, g, b, _] = run[0];
        let rgb = (r, g, b);
        let idx = if r == g && g == b {
            gray_index[percent(r)]
        } else if let Some(&index) = direct.get(&rgb) {
            index
        } else {
            find_nearest(&palette, rgb, &mut lut, &mut lut_populated)
        };
        used[idx as usize] = true;
        indexed.resize(indexed.len() + run.len(), idx);
    }
    let palette = compact_palette(&palette, &used, &mut indexed);
    (palette, indexed)
}

fn median_cut(hist: impl Iterator<Item = (Rgb, u32)>, slots: usize) -> Vec<Rgb> {
    // Flat 32K (5-5-5) RGB histogram for median-cut over > 256 distinct colors (zero SipHash).
    let mut hist_count = vec![0u32; HIST_LEN];
    let mut hist_r = vec![0u64; HIST_LEN];
    let mut hist_g = vec![0u64; HIST_LEN];
    let mut hist_b = vec![0u64; HIST_LEN];

    for ((r, g, b), count) in hist {
        let qkey = ((r as usize >> 3) << 10) | ((g as usize >> 3) << 5) | (b as usize >> 3);
        hist_count[qkey] += count;
        hist_r[qkey] += r as u64 * count as u64;
        hist_g[qkey] += g as u64 * count as u64;
        hist_b[qkey] += b as u64 * count as u64;
    }

    let mut buckets: Vec<ColorBucket> = Vec::with_capacity(2048);
    for qkey in 0..HIST_LEN {
        let count = hist_count[qkey];
        if count == 0 {
            continue;
        }
        let c = count as u64;
        let sum_r = hist_r[qkey];
        let sum_g = hist_g[qkey];
        let sum_b = hist_b[qkey];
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

    let total_buckets = buckets.len();
    let mut boxes: Vec<(usize, usize)> = vec![(0, total_buckets)];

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
        let mut split_rel = 1usize;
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

    boxes
        .iter()
        .map(|&(start, end)| {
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
        })
        .collect()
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
    if let Some((palette, indexed)) = exact_palette(flat_rgba, pixel_count) {
        return (palette, indexed, 0);
    }
    let hist = flat_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .take(pixel_count)
        .map(|&[r, g, b, _]| ((r, g, b), 1));
    let raw_palette = median_cut(hist, 256);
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
    (
        compact_palette(&raw_palette, &used, &mut indexed),
        indexed,
        cache_len,
    )
}

fn compact_palette(raw_palette: &[Rgb], used: &[bool], indexed: &mut [u8]) -> Vec<Rgb> {
    // Compact palette so every emitted `#idx;2;...` entry is actually referenced.
    let mut remap = vec![0u8; raw_palette.len()];
    let mut compact_palette = Vec::with_capacity(raw_palette.len());
    for (old_idx, &color) in raw_palette.iter().enumerate() {
        if used[old_idx] {
            remap[old_idx] = compact_palette.len() as u8;
            compact_palette.push(color);
        }
    }
    for idx in indexed {
        *idx = remap[*idx as usize];
    }

    compact_palette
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
                        safe - 1
                    } else {
                        usize::from(row * cell_h)
                    };
                    cur[y * 16 * 4] = 0;
                    if tail {
                        cur[safe * 16 * 4..].fill(0);
                    }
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
                    assert_eq!(pixels[(y - top) * 16], (0, 100, 100));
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
}
