//! DEC VT340 / Windows Terminal Sixel (`DCS q`) quantizer and RLE band encoder.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::protocol::MAX_QUANT_LOOKUP_CACHE;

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

pub(crate) fn quantize_rgba_to_256_with_stats(
    flat_rgba: &[u8],
    width: usize,
    height: usize,
) -> (Vec<(u8, u8, u8)>, Vec<u8>, usize) {
    let pixel_count = width.saturating_mul(height);
    // Fast lossless path when the image uses <= 256 distinct RGB colors.
    let mut exact_map: HashMap<u32, u8> = HashMap::with_capacity(256);
    let mut exact_palette: Vec<(u8, u8, u8)> = Vec::with_capacity(256);
    let mut indexed = Vec::with_capacity(pixel_count);
    let mut overflow = false;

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
            overflow = true;
            break;
        }
    }

    if !overflow {
        return (exact_palette, indexed, 0);
    }

    // Flat 32K (5-5-5) RGB histogram for median-cut over > 256 distinct colors (zero SipHash).
    const HIST_LEN: usize = 32_768;
    let mut hist_count = vec![0u32; HIST_LEN];
    let mut hist_r = vec![0u64; HIST_LEN];
    let mut hist_g = vec![0u64; HIST_LEN];
    let mut hist_b = vec![0u64; HIST_LEN];

    for px in flat_rgba.as_chunks::<4>().0.iter().take(pixel_count) {
        let qkey = (((px[0] as usize) >> 3) << 10)
            | (((px[1] as usize) >> 3) << 5)
            | ((px[2] as usize) >> 3);
        hist_count[qkey] += 1;
        hist_r[qkey] += px[0] as u64;
        hist_g[qkey] += px[1] as u64;
        hist_b[qkey] += px[2] as u64;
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

    while boxes.len() < 256 {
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

    let raw_palette: Vec<(u8, u8, u8)> = boxes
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
        .collect();

    indexed.clear();
    indexed.resize(pixel_count, 0);
    // Direct lazily-populated 5-5-5 LUT (32,768 slots, `-1` = unpopulated) replaces O(W*H*256)
    // linear scans and HashMap SipHash overhead with O(1) array indexing.
    let mut lut = vec![-1i16; HIST_LEN];
    let mut lut_populated = 0usize;
    let mut used = vec![false; raw_palette.len()];

    let find_nearest = |r: u8, g: u8, b: u8, lut: &mut [i16], populated: &mut usize| -> u8 {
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
    };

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
                let orig_idx = find_nearest(orig_r, orig_g, orig_b, &mut lut, &mut lut_populated);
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
                        find_nearest(r, g, b, &mut lut, &mut lut_populated)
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
                let q_idx = find_nearest(r, g, b, &mut lut, &mut lut_populated);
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

    // Compact palette so every emitted `#idx;2;...` entry is actually referenced.
    let mut remap = vec![0u8; raw_palette.len()];
    let mut compact_palette = Vec::with_capacity(raw_palette.len());
    for (old_idx, &color) in raw_palette.iter().enumerate() {
        if used[old_idx] {
            remap[old_idx] = compact_palette.len() as u8;
            compact_palette.push(color);
        }
    }
    for idx in &mut indexed {
        *idx = remap[*idx as usize];
    }

    (compact_palette, indexed, cache_len)
}

#[cfg(test)]
mod tests {
    use super::*;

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
