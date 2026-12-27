//! Contact sheets and a PNG encoder that renders one band of pixel rows at a time.
//!
//! Large outputs (an A4 page at 600 DPI is 132.8 MiB of RGBA) never exist as one buffer: the
//! caller paints each band on request and every band goes into a single PNG stream.

use anyhow::{ensure, Context, Result};
use std::io::Write as _;

/// Band buffer size used when the caller has no reason to pick another one.
pub const DEFAULT_BAND_BUDGET_BYTES: usize = 16 * 1024 * 1024;

const GLYPH_W: usize = 5;
const GLYPH_H: i64 = 8;

/// Printable ASCII (`0x20..=0x7e`), five column bytes per glyph, top pixel in bit 0.
const FONT_5X8: [u8; 95 * GLYPH_W] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x5f, 0x00, 0x00, 0x00, 0x07, 0x00, 0x07, 0x00, 0x14,
    0x7f, 0x14, 0x7f, 0x14, 0x24, 0x2a, 0x7f, 0x2a, 0x12, 0x23, 0x13, 0x08, 0x64, 0x62, 0x36, 0x49,
    0x56, 0x20, 0x50, 0x00, 0x08, 0x07, 0x03, 0x00, 0x00, 0x1c, 0x22, 0x41, 0x00, 0x00, 0x41, 0x22,
    0x1c, 0x00, 0x2a, 0x1c, 0x7f, 0x1c, 0x2a, 0x08, 0x08, 0x3e, 0x08, 0x08, 0x00, 0x80, 0x70, 0x30,
    0x00, 0x08, 0x08, 0x08, 0x08, 0x08, 0x00, 0x00, 0x60, 0x60, 0x00, 0x20, 0x10, 0x08, 0x04, 0x02,
    0x3e, 0x51, 0x49, 0x45, 0x3e, 0x00, 0x42, 0x7f, 0x40, 0x00, 0x72, 0x49, 0x49, 0x49, 0x46, 0x21,
    0x41, 0x49, 0x4d, 0x33, 0x18, 0x14, 0x12, 0x7f, 0x10, 0x27, 0x45, 0x45, 0x45, 0x39, 0x3c, 0x4a,
    0x49, 0x49, 0x31, 0x41, 0x21, 0x11, 0x09, 0x07, 0x36, 0x49, 0x49, 0x49, 0x36, 0x46, 0x49, 0x49,
    0x29, 0x1e, 0x00, 0x00, 0x14, 0x00, 0x00, 0x00, 0x40, 0x34, 0x00, 0x00, 0x00, 0x08, 0x14, 0x22,
    0x41, 0x14, 0x14, 0x14, 0x14, 0x14, 0x00, 0x41, 0x22, 0x14, 0x08, 0x02, 0x01, 0x59, 0x09, 0x06,
    0x3e, 0x41, 0x5d, 0x59, 0x4e, 0x7c, 0x12, 0x11, 0x12, 0x7c, 0x7f, 0x49, 0x49, 0x49, 0x36, 0x3e,
    0x41, 0x41, 0x41, 0x22, 0x7f, 0x41, 0x41, 0x41, 0x3e, 0x7f, 0x49, 0x49, 0x49, 0x41, 0x7f, 0x09,
    0x09, 0x09, 0x01, 0x3e, 0x41, 0x41, 0x51, 0x73, 0x7f, 0x08, 0x08, 0x08, 0x7f, 0x00, 0x41, 0x7f,
    0x41, 0x00, 0x20, 0x40, 0x41, 0x3f, 0x01, 0x7f, 0x08, 0x14, 0x22, 0x41, 0x7f, 0x40, 0x40, 0x40,
    0x40, 0x7f, 0x02, 0x1c, 0x02, 0x7f, 0x7f, 0x04, 0x08, 0x10, 0x7f, 0x3e, 0x41, 0x41, 0x41, 0x3e,
    0x7f, 0x09, 0x09, 0x09, 0x06, 0x3e, 0x41, 0x51, 0x21, 0x5e, 0x7f, 0x09, 0x19, 0x29, 0x46, 0x26,
    0x49, 0x49, 0x49, 0x32, 0x03, 0x01, 0x7f, 0x01, 0x03, 0x3f, 0x40, 0x40, 0x40, 0x3f, 0x1f, 0x20,
    0x40, 0x20, 0x1f, 0x3f, 0x40, 0x38, 0x40, 0x3f, 0x63, 0x14, 0x08, 0x14, 0x63, 0x03, 0x04, 0x78,
    0x04, 0x03, 0x61, 0x59, 0x49, 0x4d, 0x43, 0x00, 0x7f, 0x41, 0x41, 0x41, 0x02, 0x04, 0x08, 0x10,
    0x20, 0x00, 0x41, 0x41, 0x41, 0x7f, 0x04, 0x02, 0x01, 0x02, 0x04, 0x40, 0x40, 0x40, 0x40, 0x40,
    0x00, 0x03, 0x07, 0x08, 0x00, 0x20, 0x54, 0x54, 0x78, 0x40, 0x7f, 0x28, 0x44, 0x44, 0x38, 0x38,
    0x44, 0x44, 0x44, 0x28, 0x38, 0x44, 0x44, 0x28, 0x7f, 0x38, 0x54, 0x54, 0x54, 0x18, 0x00, 0x08,
    0x7e, 0x09, 0x02, 0x18, 0xa4, 0xa4, 0x9c, 0x78, 0x7f, 0x08, 0x04, 0x04, 0x78, 0x00, 0x44, 0x7d,
    0x40, 0x00, 0x20, 0x40, 0x40, 0x3d, 0x00, 0x7f, 0x10, 0x28, 0x44, 0x00, 0x00, 0x41, 0x7f, 0x40,
    0x00, 0x7c, 0x04, 0x78, 0x04, 0x78, 0x7c, 0x08, 0x04, 0x04, 0x78, 0x38, 0x44, 0x44, 0x44, 0x38,
    0xfc, 0x18, 0x24, 0x24, 0x18, 0x18, 0x24, 0x24, 0x18, 0xfc, 0x7c, 0x08, 0x04, 0x04, 0x08, 0x48,
    0x54, 0x54, 0x54, 0x24, 0x04, 0x04, 0x3f, 0x44, 0x24, 0x3c, 0x40, 0x40, 0x20, 0x7c, 0x1c, 0x20,
    0x40, 0x20, 0x1c, 0x3c, 0x40, 0x30, 0x40, 0x3c, 0x44, 0x28, 0x10, 0x28, 0x44, 0x4c, 0x90, 0x90,
    0x90, 0x7c, 0x44, 0x64, 0x54, 0x4c, 0x44, 0x00, 0x08, 0x36, 0x41, 0x00, 0x00, 0x00, 0x77, 0x00,
    0x00, 0x00, 0x41, 0x36, 0x08, 0x00, 0x02, 0x01, 0x02, 0x04, 0x02,
];

/// Number of columns in a contact sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GridCols {
    /// Picks the column count that makes the sheet closest to square.
    #[default]
    Auto,
    Fixed(usize),
}

impl GridCols {
    /// `Err` when `cols` is `0`.
    pub fn from_usize(cols: usize) -> Result<Self> {
        ensure!(
            cols >= 1,
            "grid must be \"auto\" or a whole number of columns, 1 or more"
        );
        Ok(Self::Fixed(cols))
    }

    /// Parses `"auto"` or a positive column count such as `"3"`.
    pub fn parse_str(value: &str) -> Result<Self> {
        let value = value.trim();
        if value.eq_ignore_ascii_case("auto") {
            return Ok(Self::Auto);
        }
        Self::from_usize(value.parse().unwrap_or(0))
    }

    pub fn resolve_cols(self, tile_count: usize, cell_w: u32, cell_h: u32) -> usize {
        match self {
            Self::Auto => {
                // Multiply first: dividing first can round an exact half down.
                let squared = tile_count as f64 * f64::from(cell_h) / f64::from(cell_w.max(1));
                (squared.sqrt().round() as usize).max(1)
            }
            Self::Fixed(cols) => cols.max(1),
        }
    }
}

/// Spacing and colors of a contact sheet. Colors are straight (not premultiplied) RGBA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactSheetOptions {
    /// Space between neighboring cells.
    pub gap_px: u32,
    /// Space around the whole grid.
    pub padding_px: u32,
    /// Strip below each tile for its label; `0` leaves labels out. Text grows by one step for
    /// every full 12 px.
    pub label_height_px: u32,
    pub background_rgba: [u8; 4],
    /// Color of the 1 px line just outside each tile; alpha `0` draws no line.
    pub border_rgba: [u8; 4],
    pub label_rgba: [u8; 4],
}

impl Default for ContactSheetOptions {
    fn default() -> Self {
        Self {
            gap_px: 12,
            padding_px: 12,
            label_height_px: 12,
            background_rgba: [255, 255, 255, 255],
            border_rgba: [200, 200, 200, 255],
            label_rgba: [64, 64, 64, 255],
        }
    }
}

/// Pixel geometry of a contact sheet whose tiles all occupy `cell_w x cell_h`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactSheetLayout {
    pub tile_count: usize,
    pub cols: usize,
    pub rows: usize,
    pub cell_w: u32,
    pub cell_h: u32,
    pub sheet_w: u32,
    pub sheet_h: u32,
    pub options: ContactSheetOptions,
}

impl ContactSheetLayout {
    /// `Err` without tiles, with an empty cell, or when the sheet exceeds `u32` pixels a side.
    pub fn new(
        tile_count: usize,
        cell_w: u32,
        cell_h: u32,
        grid: GridCols,
        options: &ContactSheetOptions,
    ) -> Result<Self> {
        ensure!(
            tile_count > 0 && cell_w > 0 && cell_h > 0,
            "a contact sheet needs at least one tile, and tiles cannot be empty"
        );
        let cols = grid.resolve_cols(tile_count, cell_w, cell_h);
        let rows = tile_count.div_ceil(cols);
        let side = |count: usize, cell: u64| {
            let count = u64::try_from(count).ok()?;
            let gaps = (count - 1).checked_mul(u64::from(options.gap_px))?;
            let total = count.checked_mul(cell)?.checked_add(gaps)?;
            u32::try_from(total.checked_add(2 * u64::from(options.padding_px))?).ok()
        };
        let too_large = || format!("a {cols}x{rows} grid of {cell_w}x{cell_h} px is too large");
        Ok(Self {
            tile_count,
            cols,
            rows,
            cell_w,
            cell_h,
            sheet_w: side(cols, u64::from(cell_w)).with_context(too_large)?,
            sheet_h: side(rows, u64::from(cell_h) + u64::from(options.label_height_px))
                .with_context(too_large)?,
            options: options.clone(),
        })
    }

    /// Top-left sheet pixel of tile `idx`.
    fn tile_origin(&self, idx: usize) -> (i64, i64) {
        let opts = &self.options;
        let (gap, padding) = (i64::from(opts.gap_px), i64::from(opts.padding_px));
        let pitch_x = i64::from(self.cell_w) + gap;
        let pitch_y = i64::from(self.cell_h) + i64::from(opts.label_height_px) + gap;
        (
            padding + (idx % self.cols) as i64 * pitch_x,
            padding + (idx / self.cols) as i64 * pitch_y,
        )
    }
}

/// Encodes a `width x height` RGBA8 PNG while holding at most `max_band_bytes` of pixels (always
/// at least one row). `render_band(y_start, band_height, rgba)` is called top to bottom with a
/// zeroed, tightly packed `width * band_height * 4` byte buffer.
pub fn encode_banded_png_rgba<F>(
    width: u32,
    height: u32,
    max_band_bytes: usize,
    mut render_band: F,
) -> Result<Vec<u8>>
where
    F: FnMut(u32, u32, &mut [u8]) -> Result<()>,
{
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    // Same filter as `encode_png_rgba_fast`; must follow `set_compression`, which resets it.
    encoder.set_filter(png::Filter::Sub);
    // Rejects an empty width or height, so `row_bytes` below is never zero.
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer()?;

    let row_bytes = (width as usize)
        .checked_mul(4)
        .context("PNG row is too wide")?;
    let band_rows = (max_band_bytes / row_bytes).clamp(1, height as usize) as u32;
    let mut band = vec![0u8; row_bytes * band_rows as usize];
    let mut y = 0;
    while y < height {
        let rows = band_rows.min(height - y);
        let rgba = &mut band[..row_bytes * rows as usize];
        rgba.fill(0);
        render_band(y, rows, rgba)?;
        stream.write_all(rgba).context("Failed to encode PNG")?;
        y += rows;
    }
    stream.finish().context("Failed to encode PNG")?;
    writer.finish().context("Failed to encode PNG")?;
    Ok(out)
}

/// Encodes a contact sheet as PNG, asking for tile pixels one band at a time.
///
/// `render_tile_band(tile_idx, tile_y_start, tile_band_h, rgba)` fills `cell_w * tile_band_h * 4`
/// bytes that start out as the sheet background; the result is copied, not blended. `labels[i]`
/// is centered below tile `i` and cut at the tile width; a missing entry leaves the strip blank.
/// The built-in font covers ASCII, and other characters print as `?`.
pub fn encode_contact_sheet_streaming<F>(
    layout: &ContactSheetLayout,
    labels: &[String],
    max_band_bytes: usize,
    mut render_tile_band: F,
) -> Result<Vec<u8>>
where
    F: FnMut(usize, u32, u32, &mut [u8]) -> Result<()>,
{
    let opts = &layout.options;
    let (cell_w, cell_h) = (i64::from(layout.cell_w), i64::from(layout.cell_h));
    let label_h = i64::from(opts.label_height_px);
    let tile_row_bytes = layout.cell_w as usize * 4;
    let mut tile_rgba = Vec::new();

    encode_banded_png_rgba(
        layout.sheet_w,
        layout.sheet_h,
        max_band_bytes,
        |y_start, band_h, rgba| {
            fill_rgba(rgba, opts.background_rgba);
            let mut band = Band {
                rgba,
                width: i64::from(layout.sheet_w),
                top: i64::from(y_start),
                bottom: i64::from(y_start) + i64::from(band_h),
            };
            let visible: Vec<_> = (0..layout.tile_count)
                .map(|idx| (idx, layout.tile_origin(idx)))
                .filter(|(_, (_, y))| y - 1 < band.bottom && y + cell_h + label_h.max(1) > band.top)
                .collect();
            // All borders come first: without a gap they reach into the neighboring tiles.
            if opts.border_rgba[3] > 0 {
                for &(_, (x, y)) in &visible {
                    band.fill_rect(x - 1, y - 1, cell_w + 2, cell_h + 2, opts.border_rgba);
                }
            }
            for &(idx, (x, y)) in &visible {
                let (from, to) = (y.max(band.top), (y + cell_h).min(band.bottom));
                if from < to {
                    tile_rgba.resize(tile_row_bytes * (to - from) as usize, 0);
                    fill_rgba(&mut tile_rgba, opts.background_rgba);
                    render_tile_band(idx, (from - y) as u32, (to - from) as u32, &mut tile_rgba)?;
                    for (row, src) in (from..to).zip(tile_rgba.chunks_exact(tile_row_bytes)) {
                        band.row_mut(row, x, x + cell_w).copy_from_slice(src);
                    }
                }
                if let Some(label) = labels.get(idx) {
                    band.draw_label(label, x, y + cell_h, cell_w, label_h, opts.label_rgba);
                }
            }
            Ok(())
        },
    )
}

/// Encodes a contact sheet from finished `(rgba, width, height, label)` tiles. Cells take the
/// largest tile width and height, and smaller tiles are centered in theirs.
pub fn encode_contact_sheet_rgba(
    tiles: &[(&[u8], u32, u32, &str)],
    grid: GridCols,
    opts: &ContactSheetOptions,
) -> Result<Vec<u8>> {
    for (idx, (rgba, w, h, _)) in tiles.iter().enumerate() {
        ensure!(
            rgba.len() as u128 == u128::from(*w) * u128::from(*h) * 4,
            "tile {idx}: RGBA buffer of {} bytes does not match {w}x{h} pixels",
            rgba.len()
        );
    }
    let cell_w = tiles.iter().map(|tile| tile.1).max().unwrap_or(0);
    let cell_h = tiles.iter().map(|tile| tile.2).max().unwrap_or(0);
    let layout = ContactSheetLayout::new(tiles.len(), cell_w, cell_h, grid, opts)?;
    let labels: Vec<String> = tiles.iter().map(|tile| tile.3.to_string()).collect();
    encode_contact_sheet_streaming(
        &layout,
        &labels,
        DEFAULT_BAND_BUDGET_BYTES,
        |idx, y_start, _, band| {
            let (rgba, w, h, _) = tiles[idx];
            let (left, top) = ((cell_w - w) as usize / 2 * 4, (cell_h - h) / 2);
            let row_bytes = w as usize * 4;
            for (y, dst) in (y_start..).zip(band.chunks_exact_mut(cell_w as usize * 4)) {
                if (top..top + h).contains(&y) {
                    let start = (y - top) as usize * row_bytes;
                    dst[left..left + row_bytes].copy_from_slice(&rgba[start..start + row_bytes]);
                }
            }
            Ok(())
        },
    )
}

fn fill_rgba(buf: &mut [u8], color: [u8; 4]) {
    buf.as_chunks_mut::<4>().0.fill(color);
}

/// Sheet rows `top..bottom`, addressed in sheet coordinates.
struct Band<'a> {
    rgba: &'a mut [u8],
    width: i64,
    top: i64,
    bottom: i64,
}

impl Band<'_> {
    fn row_mut(&mut self, y: i64, x0: i64, x1: i64) -> &mut [u8] {
        let row = (y - self.top) * self.width;
        &mut self.rgba[(row + x0) as usize * 4..(row + x1) as usize * 4]
    }

    fn fill_rect(&mut self, x: i64, y: i64, w: i64, h: i64, color: [u8; 4]) {
        let (x0, x1) = (x.max(0), (x + w).min(self.width));
        for row in y.max(self.top)..(y + h).min(self.bottom) {
            fill_rgba(self.row_mut(row, x0, x1), color);
        }
    }

    fn draw_label(&mut self, text: &str, x: i64, y: i64, w: i64, h: i64, color: [u8; 4]) {
        let scale = (h / 12).max(1);
        let advance = (GLYPH_W as i64 + 1) * scale;
        let len = (text.chars().count() as i64).min(w / advance);
        let left = x + (w - len * advance) / 2;
        let top = y + (h - GLYPH_H * scale).max(0) / 2;
        for (i, ch) in (0..len).zip(text.chars()) {
            let ch = if matches!(ch, ' '..='~') { ch } else { '?' };
            let glyph = (ch as usize - ' ' as usize) * GLYPH_W;
            for (col, bits) in (0..).zip(&FONT_5X8[glyph..glyph + GLYPH_W]) {
                for row in (0..GLYPH_H).filter(|row| bits >> row & 1 == 1) {
                    let (px, py) = (left + i * advance + col * scale, top + row * scale);
                    self.fill_rect(px, py, scale, scale.min(y + h - py), color);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const A4_600: (u32, u32) = (4961, 7016);
    const SMALL_BUDGET: usize = 2 * 1024 * 1024;

    /// Decodes row by row, so the large sheets are never held as one buffer here either.
    fn decode_rows(png: &[u8], mut check: impl FnMut(usize, &[u8])) -> (u32, u32) {
        let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
        let size = (reader.info().width, reader.info().height);
        assert_eq!(
            reader.output_color_type(),
            (png::ColorType::Rgba, png::BitDepth::Eight)
        );
        let mut rows = 0;
        while let Some(row) = reader.next_row().unwrap() {
            check(rows, row.data());
            rows += 1;
        }
        reader.finish().unwrap();
        assert_eq!(rows, size.1 as usize);
        size
    }

    fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut rgba = Vec::new();
        let (w, h) = decode_rows(png, |_, row| rgba.extend_from_slice(row));
        (w, h, rgba)
    }

    fn pixel(row: &[u8], x: usize) -> [u8; 4] {
        row[x * 4..x * 4 + 4].try_into().unwrap()
    }

    /// Every row is the row above moved left by three pixels, so painting is a plain copy.
    fn pattern(seed: usize, x: usize, y: usize) -> [u8; 4] {
        let i = seed + x + 3 * y;
        [i as u8, (i >> 8) as u8, (i >> 16) as u8, 255]
    }

    fn paint_pattern(seed: usize, width: u32, y_start: u32, rgba: &mut [u8]) {
        let row_bytes = width as usize * 4;
        let rows = rgba.len() / row_bytes;
        let line: Vec<u8> = (0..width as usize + 3 * rows)
            .flat_map(|x| pattern(seed, x, y_start as usize))
            .collect();
        for (y, row) in rgba.chunks_exact_mut(row_bytes).enumerate() {
            row.copy_from_slice(&line[y * 12..y * 12 + row_bytes]);
        }
    }

    #[test]
    fn grid_cols_parse_and_resolve_without_caps() {
        assert_eq!(GridCols::parse_str(" Auto ").unwrap(), GridCols::Auto);
        assert_eq!(GridCols::parse_str("300").unwrap(), GridCols::Fixed(300));
        for bad in ["0", "-1", "1.5", "", "wide"] {
            assert!(GridCols::parse_str(bad).is_err(), "{bad:?}");
        }
        assert!(GridCols::from_usize(0).is_err());

        // round(sqrt(n * h / w)), at least 1 and not limited by the tile count.
        assert_eq!(GridCols::Auto.resolve_cols(4, 100, 100), 2);
        assert_eq!(GridCols::Auto.resolve_cols(12, 1240, 1754), 4);
        assert_eq!(GridCols::Auto.resolve_cols(6, 1920, 1080), 2);
        assert_eq!(GridCols::Auto.resolve_cols(100, 100, 100), 10);
        assert_eq!(GridCols::Auto.resolve_cols(11, 880, 980), 4);
        assert_eq!(GridCols::Auto.resolve_cols(2, 800, 3200), 3);
        assert_eq!(GridCols::Auto.resolve_cols(1, 1000, 10), 1);
        assert_eq!(GridCols::Auto.resolve_cols(0, 0, 10), 1);
        assert_eq!(GridCols::Fixed(9).resolve_cols(20, 100, 100), 9);
    }

    #[test]
    fn layout_is_uncapped_and_rejects_impossible_sizes() {
        let opts = ContactSheetOptions::default();
        let layout = ContactSheetLayout::new(20, 1000, 500, GridCols::Fixed(9), &opts).unwrap();
        assert_eq!((layout.cols, layout.rows), (9, 3));
        assert_eq!(layout.sheet_w, 9 * 1000 + 8 * 12 + 24);
        assert_eq!(layout.sheet_h, 3 * (500 + 12) + 2 * 12 + 24);

        for (n, w, h, grid) in [
            (0, 10, 10, GridCols::Auto),
            (1, 0, 10, GridCols::Auto),
            (1, 10, 0, GridCols::Auto),
            (2, u32::MAX, 10, GridCols::Fixed(2)),
            (2, 10, u32::MAX, GridCols::Fixed(1)),
            (1, 10, 10, GridCols::Fixed(usize::MAX)),
            (usize::MAX, 10, 10, GridCols::Fixed(1)),
        ] {
            assert!(
                ContactSheetLayout::new(n, w, h, grid, &opts).is_err(),
                "{n} {w}x{h} {grid:?}"
            );
        }
    }

    #[test]
    fn banded_encoder_reports_empty_sizes_and_render_errors() {
        assert!(encode_banded_png_rgba(0, 1, 64, |_, _, _| Ok(())).is_err());
        assert!(encode_banded_png_rgba(1, 0, 64, |_, _, _| Ok(())).is_err());
        let err = encode_banded_png_rgba(4, 4, 16, |y, _, _| {
            ensure!(y < 2, "page went away");
            Ok(())
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "page went away");
    }

    #[test]
    fn a4_600_dpi_page_streams_through_a_small_band() {
        let (w, h) = A4_600;
        let band_rows = SMALL_BUDGET / (w as usize * 4);
        let mut next_y = 0;
        let png = encode_banded_png_rgba(w, h, SMALL_BUDGET, |y, rows, rgba| {
            assert_eq!(y, next_y);
            assert!(rgba.len() <= SMALL_BUDGET);
            assert_eq!(rgba.len(), w as usize * rows as usize * 4);
            next_y += rows;
            paint_pattern(0, w, y, rgba);
            Ok(())
        })
        .unwrap();
        assert_eq!(next_y, h);

        let mut expected = vec![0; w as usize * 4];
        let size = decode_rows(&png, |y, row| {
            // Both sides of every band seam, plus the last row.
            if y % band_rows == 0 || y % band_rows == band_rows - 1 || y == h as usize - 1 {
                paint_pattern(0, w, y as u32, &mut expected);
                assert!(row == expected, "row {y} differs");
            }
        });
        assert_eq!(size, (w, h));
    }

    #[test]
    fn two_column_a4_600_dpi_sheet_streams_through_a_small_band() {
        let (w, h) = A4_600;
        let opts = ContactSheetOptions::default();
        let layout = ContactSheetLayout::new(2, w, h, GridCols::Fixed(2), &opts).unwrap();
        assert_eq!((layout.sheet_w, layout.sheet_h), (9958, 7052));
        let band_rows = SMALL_BUDGET / (layout.sheet_w as usize * 4);
        let labels = ["1".to_string(), "2".to_string()];
        let png = encode_contact_sheet_streaming(&layout, &labels, SMALL_BUDGET, {
            |idx, y, rows, rgba| {
                assert_eq!(rgba.len(), w as usize * rows as usize * 4);
                paint_pattern(idx * 100, w, y, rgba);
                Ok(())
            }
        })
        .unwrap();

        let (w, h) = (w as usize, h as usize);
        let lefts = [12, 12 + w + 12];
        let mut label_px = [0; 2];
        let size = decode_rows(&png, |y, row| {
            for (idx, left) in lefts.into_iter().enumerate() {
                if (12..12 + h).contains(&y) {
                    assert_eq!(pixel(row, left - 1), opts.border_rgba);
                    assert_eq!(pixel(row, left + w), opts.border_rgba);
                    if y % band_rows == 0 || y % band_rows == band_rows - 1 {
                        for x in 0..w {
                            assert_eq!(pixel(row, left + x), pattern(idx * 100, x, y - 12));
                        }
                    }
                } else if (12 + h..12 + h + 12).contains(&y) {
                    label_px[idx] += (left..left + w)
                        .filter(|&x| pixel(row, x) == opts.label_rgba)
                        .count();
                } else if y == 0 {
                    assert_eq!(pixel(row, left), opts.background_rgba);
                }
            }
        });
        assert_eq!(size, (9958, 7052));
        // Set bits of the "1" and "2" glyphs.
        assert_eq!(label_px, [10, 16]);
    }

    #[test]
    fn sheet_pixels_do_not_depend_on_the_band_size() {
        for (gap_px, padding_px, label_height_px) in
            [(12, 12, 12), (0, 0, 0), (0, 0, 5), (3, 1, 30)]
        {
            let opts = ContactSheetOptions {
                gap_px,
                padding_px,
                label_height_px,
                ..Default::default()
            };
            let layout = ContactSheetLayout::new(5, 50, 23, GridCols::Fixed(2), &opts).unwrap();
            let labels = ["gy 1", "한글", "a label far wider than its tile", ""].map(String::from);
            let encode = |budget| {
                let png =
                    encode_contact_sheet_streaming(&layout, &labels, budget, |i, y, _, px| {
                        paint_pattern(i * 7, 50, y, px);
                        Ok(())
                    });
                decode(&png.unwrap())
            };
            let whole = encode(DEFAULT_BAND_BUDGET_BYTES);
            assert_eq!((whole.0, whole.1), (layout.sheet_w, layout.sheet_h));
            for rows in [0, 1, 7] {
                assert!(
                    encode(layout.sheet_w as usize * 4 * rows) == whole,
                    "{rows}"
                );
            }
            for idx in 0..5 {
                let (x, y) = layout.tile_origin(idx);
                for (dx, dy) in [(0, 0), (49, 22)] {
                    let at = (y as usize + dy) * whole.0 as usize + x as usize + dx;
                    assert_eq!(pixel(&whole.2, at), pattern(idx * 7, dx, dy), "tile {idx}");
                }
            }
        }
    }

    #[test]
    fn rendered_tiles_make_a_sheet_with_a_short_last_row() {
        let opts = ContactSheetOptions::default();
        let solid = |w: usize, h: usize, color: [u8; 4]| color.repeat(w * h);
        let (red, green, blue) = ([255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]);
        let (a, b, c) = (
            solid(40, 30, red),
            solid(20, 10, green),
            solid(40, 30, blue),
        );
        let tiles: [(&[u8], u32, u32, &str); 3] =
            [(&a, 40, 30, "1"), (&b, 20, 10, "2"), (&c, 40, 30, "3")];
        let png = encode_contact_sheet_rgba(&tiles, GridCols::Fixed(2), &opts).unwrap();
        let (w, h, rgba) = decode(&png);
        assert_eq!((w, h), (12 + 40 + 12 + 40 + 12, 12 + 42 + 12 + 42 + 12));
        let at = |x: usize, y: usize| pixel(&rgba, y * w as usize + x);
        let white = opts.background_rgba;
        assert_eq!((at(12, 12), at(51, 41)), (red, red));
        // The 20x10 tile is centered in its 40x30 cell.
        assert_eq!((at(64, 12), at(73, 22)), (white, white));
        assert_eq!((at(74, 22), at(93, 31), at(94, 31)), (green, green, white));
        assert_eq!((at(12, 66), at(51, 95)), (blue, blue));
        // Nothing, not even a border, where the last row has no tile.
        for y in 65..h as usize {
            assert!((63..w as usize).all(|x| at(x, y) == white), "row {y}");
        }

        let short: [(&[u8], u32, u32, &str); 1] = [(&a, 40, 31, "1")];
        assert!(encode_contact_sheet_rgba(&short, GridCols::Auto, &opts).is_err());
        assert!(encode_contact_sheet_rgba(&[], GridCols::Auto, &opts).is_err());
    }
}
