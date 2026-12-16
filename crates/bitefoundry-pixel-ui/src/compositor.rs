//! Paint cell-aligned regions, composite overlays back to front, then emit
//! the visible pixels outside any cell-rendered popups.
use crate::surface::{PixelSurface, Rgba};
use anyhow::Result;
use bitefoundry_media::{
    compute_dirty_sixel_strips, compute_sixel_safe_pixel_height,
    delete_kitty_image_with_passthrough as delete, emit_sixel_strip_with_scratch,
    encode_iterm2_rgba, encode_kitty_band_rgba, write_tmux_passthrough, CanvasBandGeom,
    PixelLayerTracker, SixelScratch, TerminalImageProtocol as Protocol, KITTY_BAND_ID_BASE,
    KITTY_BAND_ROWS,
};
use ratatui::layout::Rect;
use std::io::Write;

pub const KITTY_OVERLAY_ID_BASE: u32 = 14_300;

/// A cell-aligned region. Give each slot a distinct, stable Kitty ID range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionSpec {
    pub rect: Rect,
    pub background: Rgba,
    pub kitty_base: u32,
}

// Reserve 10,000 IDs for the main canvas, 700 for pieces and 200 per other
// region. Taller images continue in interleaved slots after the reserved IDs.
fn band_id<const N: usize>(slot: usize, kitty_base: u32, n: u16) -> u32 {
    let id = kitty_base + u32::from(n);
    if (kitty_base == KITTY_BAND_ID_BASE && id >= KITTY_OVERLAY_ID_BASE)
        || (kitty_base != KITTY_BAND_ID_BASE && n >= 200)
    {
        15_800 + (N as u32 + 1) * u32::from(n) + slot as u32
    } else {
        id
    }
}

fn piece_id<const N: usize>(n: u32) -> u32 {
    if n < 700 {
        KITTY_OVERLAY_ID_BASE + n
    } else {
        15_800 + (N as u32 + 1) * n + N as u32
    }
}

type CellSize = (u16, u16);

#[derive(Default)]
pub struct PixelRegion {
    pub rect: Rect,
    pub cell: CellSize,
    pub background: Rgba,
    pub base_rgba: Vec<u8>,
    present_rgba: Vec<u8>,
    prev_rgba: Vec<u8>,
    kitty_base: u32,
    oversized: bool,
    previous: (Rect, CellSize, u32),
    bands: u16,
    present_idle: u8,
}

fn dimensions(r: Rect, (cw, ch): CellSize) -> (u32, u32) {
    (
        u32::from(r.width) * u32::from(cw),
        u32::from(r.height) * u32::from(ch),
    )
}

pub const MAX_SURFACE_RGBA_BYTES: usize = 128 * 1024 * 1024;

fn surface_bytes((w, h): (u32, u32)) -> Option<usize> {
    (w as usize)
        .checked_mul(h as usize)?
        .checked_mul(4)
        .filter(|n| *n <= MAX_SURFACE_RGBA_BYTES)
}

impl PixelRegion {
    /// Returns false for an oversized buffer. Skip painting until resize succeeds.
    #[must_use]
    pub fn resize(&mut self, rect: Rect, cell: CellSize, background: Rgba) -> bool {
        let (w, h) = dimensions(rect, cell);
        self.present_rgba.clear();
        let Some(bytes) = surface_bytes((w, h)) else {
            self.rect = Rect::ZERO;
            self.cell = cell;
            self.base_rgba.clear();
            self.oversized = true;
            return false;
        };
        if (w, h) != dimensions(self.rect, self.cell) || background != self.background {
            self.base_rgba.resize(bytes, 0);
            // Release what a much larger layout left behind.
            if bytes == 0 || self.base_rgba.capacity() > bytes.saturating_mul(2).max(64 * 1024) {
                self.base_rgba.shrink_to(bytes);
            }
            if bytes != 0 {
                PixelSurface::new(&mut self.base_rgba, w, h).clear(background);
            }
        }
        self.background = background;
        self.rect = rect;
        self.cell = cell;
        self.oversized = false;
        true
    }

    pub fn is_oversized(&self) -> bool {
        self.oversized
    }

    /// Paint a nonempty region, invalidating its previous overlays.
    pub fn surface(&mut self) -> PixelSurface<'_> {
        let (w, h) = dimensions(self.rect, self.cell);
        self.present_rgba.clear();
        PixelSurface::new(&mut self.base_rgba, w, h)
    }

    /// Keep hairlines and thumbs above this exclusive lower edge.
    pub fn safe_height(&self, protocol: Protocol) -> u32 {
        if protocol == Protocol::Sixel {
            compute_sixel_safe_pixel_height(self.rect.height, self.cell.1)
        } else {
            dimensions(self.rect, self.cell).1
        }
    }

    pub fn present_rgba(&self) -> &[u8] {
        if self.present_rgba.is_empty() {
            &self.base_rgba
        } else {
            &self.present_rgba
        }
    }

    /// Start a region-local overlay without a second, card-sized temporary.
    pub fn overlay_rgba(&mut self) -> Option<PixelSurface<'_>> {
        if self.base_rgba.is_empty() {
            return None;
        }
        let (w, h) = dimensions(self.rect, self.cell);
        Some(PixelSurface::new(self.overlay_bytes(), w, h))
    }

    /// Borrow the same overlay as tightly packed RGBA for byte-oriented painters.
    /// Empty regions have an empty slice.
    pub fn overlay_bytes(&mut self) -> &mut [u8] {
        if self.present_rgba.is_empty() {
            self.present_rgba.clone_from(&self.base_rgba);
        }
        &mut self.present_rgba
    }

    /// Blend a premultiplied color over the visible pixels as tiny-skia's lowp
    /// `SourceOver` does, writing directly to `present_rgba` without seeding it
    /// from `base_rgba` when no overlay exists yet.
    fn tint(&mut self, src: [u16; 4]) {
        let inv = 255 - src[3];
        let [sr, sg, sb, sa] = src;
        // `d * inv <= 65025`, so `+ 255 >> 8` matches `div_ceil(256)` without
        // blocking auto-vectorization on multi-megapixel regions.
        let blend = |d: u8, s: u16| (s + ((u16::from(d) * inv + 255) >> 8)) as u8;
        if self.present_rgba.is_empty() {
            self.present_rgba.resize(self.base_rgba.len(), 0);
            let dst = self.present_rgba.as_chunks_mut::<4>().0;
            let base = self.base_rgba.as_chunks::<4>().0;
            for (d, b) in dst.iter_mut().zip(base) {
                d[0] = blend(b[0], sr);
                d[1] = blend(b[1], sg);
                d[2] = blend(b[2], sb);
                d[3] = blend(b[3], sa);
            }
        } else {
            for px in self.present_rgba.as_chunks_mut::<4>().0 {
                px[0] = blend(px[0], sr);
                px[1] = blend(px[1], sg);
                px[2] = blend(px[2], sb);
                px[3] = blend(px[3], sa);
            }
        }
    }

    pub fn placed_bands(&self) -> u16 {
        self.bands
    }

    fn emit_normal<const N: usize>(
        &mut self,
        out: &mut impl Write,
        protocol: Protocol,
        slot: usize,
        tracker: &mut PixelLayerTracker,
        passthrough: bool,
        scratch: &mut SixelScratch,
    ) -> Result<()> {
        let r = self.rect;
        let rgba = if self.present_rgba.is_empty() {
            &self.base_rgba
        } else {
            &self.present_rgba
        };
        if protocol == Protocol::Sixel {
            return sixel(
                out,
                r,
                self.cell,
                self.background,
                rgba,
                &mut self.prev_rgba,
                passthrough,
                scratch,
            );
        }
        // Record each sent band at once. A frame of another size keeps the old
        // `prev_rgba` until every band is sent, so a failure resends them all.
        let same = self.prev_rgba.len() == rgba.len();
        let row_bytes = rgba.len() / usize::from(r.height);
        for row in (0..r.height).step_by(KITTY_BAND_ROWS.into()) {
            let n = row / KITTY_BAND_ROWS;
            let band = Rect::new(
                r.x,
                r.y + row,
                r.width,
                (r.height - row).min(KITTY_BAND_ROWS),
            );
            let range = usize::from(row) * row_bytes..usize::from(row + band.height) * row_bytes;
            if same && self.prev_rgba[range.clone()] == rgba[range.clone()] {
                continue;
            }
            let id = band_id::<N>(slot, self.kitty_base, n);
            let kitty = (protocol == Protocol::Kitty).then_some(id);
            let data = &rgba[range.clone()];
            image(out, band, self.cell, data, kitty, tracker, passthrough)?;
            if kitty.is_some() {
                self.bands = self.bands.max(n + 1);
            }
            if same {
                self.prev_rgba[range.clone()].copy_from_slice(&rgba[range]);
            }
        }
        if !same {
            self.prev_rgba.clone_from(rgba);
        }
        Ok(())
    }
}

pub struct PixelCompositor<const N: usize> {
    regions: [PixelRegion; N],
    cuts: Vec<Rect>,
    pieces: u32,
    protocol: Option<Protocol>,
    tmux_passthrough: bool,
    sixel_scratch: SixelScratch,
    overlay_card: Vec<u8>,
    overlay_card_used: bool,
    overlay_card_idle: u8,
    cut_scratch: Vec<u8>,
    cut_prev: Vec<u8>,
    cut_scratch_idle: u8,
}

impl<const N: usize> Default for PixelCompositor<N> {
    fn default() -> Self {
        Self {
            regions: std::array::from_fn(|_| PixelRegion::default()),
            cuts: Vec::new(),
            pieces: 0,
            protocol: None,
            tmux_passthrough: false,
            sixel_scratch: SixelScratch::default(),
            overlay_card: Vec::new(),
            overlay_card_used: false,
            overlay_card_idle: 0,
            cut_scratch: Vec::new(),
            cut_prev: Vec::new(),
            cut_scratch_idle: 0,
        }
    }
}

/// Count a frame without use and report when a held buffer has idled for two.
fn idle(count: &mut u8, used: bool, held: bool) -> bool {
    if used {
        *count = 0;
        return false;
    }
    if held {
        *count = count.saturating_add(1);
    }
    held && *count >= 2
}

impl<const N: usize> PixelCompositor<N> {
    pub fn tmux_passthrough(&self) -> bool {
        self.tmux_passthrough
    }

    pub fn set_tmux_passthrough(&mut self, enabled: bool) {
        self.tmux_passthrough = enabled;
    }

    pub fn delete_all_kitty(&mut self, out: &mut impl Write) -> std::io::Result<()> {
        for (slot, r) in self.regions.iter_mut().enumerate() {
            for n in 0..r.bands {
                delete(
                    out,
                    band_id::<N>(slot, r.previous.2, n),
                    self.tmux_passthrough,
                )?;
            }
            r.bands = 0;
            r.prev_rgba.clear();
        }
        for n in 0..self.pieces {
            delete(out, piece_id::<N>(n), self.tmux_passthrough)?;
        }
        self.pieces = 0;
        Ok(())
    }

    pub fn region(&self, slot: usize) -> &PixelRegion {
        &self.regions[slot]
    }

    pub fn region_mut(&mut self, slot: usize) -> &mut PixelRegion {
        &mut self.regions[slot]
    }

    pub fn piece_count(&self) -> usize {
        self.pieces as usize
    }

    pub fn placed_bands(&self, slot: usize) -> u16 {
        self.region(slot).placed_bands()
    }

    /// Resize every slot using a shared, nonzero cell size in pixels.
    /// Skip the frame if any region exceeds the RGBA limit.
    #[must_use]
    pub fn layout(&mut self, regions: [RegionSpec; N], cell: CellSize) -> bool {
        let mut fits = true;
        for (region, spec) in self.regions.iter_mut().zip(regions) {
            region.kitty_base = spec.kitty_base;
            fits &= region.resize(spec.rect, cell, spec.background);
        }
        fits
    }

    pub fn reset_overlays(&mut self) {
        for region in &mut self.regions {
            region.present_rgba.clear();
        }
    }

    /// The cell size shared by every region `area` overlaps, or None if they differ.
    fn overlay_cell(&self, area: Rect) -> Option<CellSize> {
        let mut cells = self
            .regions
            .iter()
            .filter(|r| !r.rect.intersection(area).is_empty())
            .map(|r| r.cell);
        let cell = cells
            .next()
            .or_else(|| self.regions.first().map(|r| r.cell))
            .unwrap_or_default();
        cells.all(|c| c == cell).then_some(cell)
    }

    /// Draw once in card-local coordinates, seeded with the opaque pixels beneath it.
    /// Include shadow padding in the cell bounds. Only intersected regions need a copy.
    /// Returns false if the card exceeds the RGBA limit or spans different cell sizes.
    #[must_use]
    pub fn composite_overlay(&mut self, area: Rect, draw: impl FnOnce(PixelSurface<'_>)) -> bool {
        let Some(cell) = self.overlay_cell(area) else {
            return false;
        };
        let (w, h) = dimensions(area, cell);
        let Some(bytes) = surface_bytes((w, h)) else {
            return false;
        };
        if bytes == 0 || !self.regions.iter().any(|r| r.rect.intersects(area)) {
            return true;
        }
        let covered: u32 = self
            .regions
            .iter()
            .map(|r| r.rect.intersection(area).area())
            .sum();
        let card = &mut self.overlay_card;
        card.resize(bytes, 0);
        if covered < area.area() {
            // Cells outside every region start transparent, as in a fresh card.
            card.fill(0);
        }
        self.overlay_card_used = true;
        for region in &self.regions {
            let clip = region.rect.intersection(area);
            if clip.is_empty() {
                continue;
            }
            copy_rows(
                region.present_rgba(),
                region.rect,
                card,
                area,
                clip,
                region.cell,
            );
        }
        draw(PixelSurface::new(card, w, h));
        for region in &mut self.regions {
            let clip = region.rect.intersection(area);
            if !clip.is_empty() {
                // A card over the whole region overwrites every byte.
                if region.present_rgba.is_empty() && clip == region.rect {
                    region.present_rgba.resize(region.base_rgba.len(), 0);
                }
                let rect = region.rect;
                let cell = region.cell;
                copy_rows(card, area, region.overlay_bytes(), rect, clip, cell);
            }
        }
        true
    }

    /// Dim every region with `scrim` as `PixelSurface::fill_rect` does, keeping
    /// overlays already composited, then draw the card as [`Self::composite_overlay`].
    /// Returns false, dimming nothing, when `composite_overlay` would.
    #[must_use]
    pub fn composite_overlay_scrim(
        &mut self,
        area: Rect,
        scrim: Rgba,
        draw: impl FnOnce(PixelSurface<'_>),
    ) -> bool {
        let Some(cell) = self.overlay_cell(area) else {
            return false;
        };
        let Some(bytes) = surface_bytes(dimensions(area, cell)) else {
            return false;
        };
        if bytes == 0 || !self.regions.iter().any(|r| r.rect.intersects(area)) {
            return true;
        }
        let sized = |r: &PixelRegion| {
            r.base_rgba.is_empty()
                || surface_bytes(dimensions(r.rect, r.cell)) == Some(r.base_rgba.len())
        };
        if !self.regions.iter().all(sized) {
            return false;
        }
        let [r, g, b, a] = scrim;
        let c = tiny_skia::Color::from_rgba8(r, g, b, a).premultiply();
        let src = [c.red(), c.green(), c.blue(), c.alpha()].map(|v| (v * 255. + 0.5) as u16);
        for region in &mut self.regions {
            region.tint(src);
        }
        self.composite_overlay(area, draw)
    }

    /// Clear obsolete placements before writing any new image. A moved cut
    /// invalidates both sides, even when the underlying pixels are identical.
    pub fn emit(
        &mut self,
        out: &mut impl Write,
        protocol: Protocol,
        tracker: &mut PixelLayerTracker,
        cuts: &[Rect],
    ) -> Result<()> {
        let passthrough = self.tmux_passthrough;
        let switched = self.protocol != Some(protocol);
        let changed = |r: &PixelRegion| switched || r.previous != (r.rect, r.cell, r.kitty_base);
        let recut = cuts != self.cuts || self.regions.iter().any(changed);
        if recut {
            for n in 0..self.pieces {
                delete(out, piece_id::<N>(n), passthrough)?;
            }
            self.pieces = 0;
        }
        for (slot, r) in self.regions.iter_mut().enumerate() {
            let (old, ..) = r.previous;
            if changed(r)
                || recut
                    && (cuts.iter().any(|c| r.rect.intersects(*c))
                        || self.cuts.iter().any(|c| old.intersects(*c)))
            {
                for n in 0..r.bands {
                    delete(out, band_id::<N>(slot, r.previous.2, n), passthrough)?;
                }
                r.bands = 0;
                if self.protocol.is_some_and(|p| p != Protocol::Kitty) {
                    for row in old.rows() {
                        write!(out, "\x1b[{};{}H\x1b[{}X", row.y + 1, row.x + 1, row.width)?;
                    }
                }
                r.prev_rgba.clear();
                r.prev_rgba.shrink_to(r.base_rgba.len());
            }
        }
        let mut next = 0;
        for (slot, r) in self.regions.iter_mut().enumerate() {
            r.previous = (r.rect, r.cell, r.kitty_base);
            if r.rect.is_empty() {
                continue;
            }
            if !cuts.iter().any(|c| r.rect.intersects(*c)) {
                let scratch = &mut self.sixel_scratch;
                r.emit_normal::<N>(out, protocol, slot, tracker, passthrough, scratch)?;
                continue;
            }
            let mut pieces = vec![r.rect];
            for &cut in cuts {
                pieces = pieces
                    .into_iter()
                    .flat_map(|p| outside_popup(p, cut))
                    .filter(|p| !p.is_empty())
                    .collect();
            }
            let dirty = r.present_rgba() != r.prev_rgba;
            for piece in pieces {
                if dirty {
                    let Some(bytes) = surface_bytes(dimensions(piece, r.cell)) else {
                        continue;
                    };
                    // The piece is its own clip, so every byte is overwritten.
                    let data = &mut self.cut_scratch;
                    data.resize(bytes, 0);
                    copy_rows(r.present_rgba(), r.rect, data, piece, piece, r.cell);
                    if protocol == Protocol::Sixel {
                        let (bg, prev) = (r.background, &mut self.cut_prev);
                        prev.clear();
                        let scratch = &mut self.sixel_scratch;
                        sixel(out, piece, r.cell, bg, data, prev, passthrough, scratch)?;
                    } else {
                        let kitty = (protocol == Protocol::Kitty).then(|| piece_id::<N>(next));
                        image(out, piece, r.cell, data, kitty, tracker, passthrough)?;
                    }
                }
                if protocol == Protocol::Kitty {
                    next += 1;
                }
            }
            if dirty {
                r.prev_rgba.clone_from(if r.present_rgba.is_empty() {
                    &r.base_rgba
                } else {
                    &r.present_rgba
                });
            }
        }
        self.pieces = next;
        self.cuts.clear();
        self.cuts.extend_from_slice(cuts);
        self.protocol = Some(protocol);
        for r in &mut self.regions {
            let held = r.present_rgba.capacity() > 0;
            if idle(&mut r.present_idle, !r.present_rgba.is_empty(), held) {
                r.present_rgba.shrink_to(0);
            }
        }
        let used = std::mem::take(&mut self.overlay_card_used);
        let held = self.overlay_card.capacity() > 0;
        if idle(&mut self.overlay_card_idle, used, held) {
            self.overlay_card.clear();
            self.overlay_card.shrink_to(0);
        }
        let held = self.cut_scratch.capacity() + self.cut_prev.capacity() > 0;
        if idle(&mut self.cut_scratch_idle, !cuts.is_empty(), held) {
            for v in [&mut self.cut_scratch, &mut self.cut_prev] {
                v.clear();
                v.shrink_to(0);
            }
        }
        Ok(())
    }
}

/// Top, left, right and bottom pieces remaining after clipping a popup.
pub fn outside_popup(canvas: Rect, popup: Rect) -> [Rect; 4] {
    let cut = canvas.intersection(popup);
    if cut.is_empty() {
        return [canvas, Rect::ZERO, Rect::ZERO, Rect::ZERO];
    }
    [
        Rect::new(canvas.x, canvas.y, canvas.width, cut.y - canvas.y),
        Rect::new(canvas.x, cut.y, cut.x - canvas.x, cut.height),
        Rect::new(cut.right(), cut.y, canvas.right() - cut.right(), cut.height),
        Rect::new(
            canvas.x,
            cut.bottom(),
            canvas.width,
            canvas.bottom() - cut.bottom(),
        ),
    ]
}

fn copy_rows(src: &[u8], from: Rect, dst: &mut [u8], to: Rect, clip: Rect, cell: CellSize) {
    let (w, h) = dimensions(clip, cell);
    let len = w as usize * 4;
    let offset = |r: Rect, row: u32| {
        let x = u32::from(clip.x - r.x) * u32::from(cell.0);
        let y = u32::from(clip.y - r.y) * u32::from(cell.1) + row;
        (y as usize * dimensions(r, cell).0 as usize + x as usize) * 4
    };
    for row in 0..h {
        let (s, d) = (offset(from, row), offset(to, row));
        dst[d..d + len].copy_from_slice(&src[s..s + len]);
    }
}

fn image(
    out: &mut impl Write,
    r: Rect,
    cell: CellSize,
    rgba: &[u8],
    kitty: Option<u32>,
    tracker: &mut PixelLayerTracker,
    passthrough: bool,
) -> Result<()> {
    let (w, h) = dimensions(r, cell);
    let payload = if let Some(id) = kitty {
        tracker.mark_kitty_used();
        encode_kitty_band_rgba(rgba, w, h, r.width, r.height, id)?
    } else {
        let osc = encode_iterm2_rgba(rgba, w, h, r.width, r.height)?;
        // Keep a single image for ordinary regions. An oversized OSC needs
        // independent, cell-aligned PNGs, each with its own absolute CUP.
        let limit = if passthrough { 512 * 1024 } else { 1024 * 1024 };
        if osc.len() > limit && r.height > 1 {
            let rows = r.height / 2;
            let (top, bottom) =
                rgba.split_at(rgba.len() / usize::from(r.height) * usize::from(rows));
            let first = Rect { height: rows, ..r };
            image(out, first, cell, top, None, tracker, passthrough)?;
            return image(
                out,
                Rect {
                    y: r.y + rows,
                    height: r.height - rows,
                    ..r
                },
                cell,
                bottom,
                None,
                tracker,
                passthrough,
            );
        }
        if passthrough && osc.len() > limit {
            anyhow::ensure!(r.width > 1, "iTerm2 cell exceeds tmux payload limit");
            let left = r.width / 2;
            for (x, width) in [(r.x, left), (r.x + left, r.width - left)] {
                let tile = Rect { x, width, ..r };
                let mut data = vec![0; rgba.len() / usize::from(r.width) * usize::from(width)];
                copy_rows(rgba, r, &mut data, tile, tile, cell);
                image(out, tile, cell, &data, None, tracker, true)?;
            }
            return Ok(());
        }
        osc
    };
    // Every chunk continues the first one's image, so move the cursor once.
    for (i, chunk) in payload.split_inclusive("\x1b\\").enumerate() {
        if i == 0 {
            write!(out, "\x1b[{};{}H", r.y + 1, r.x + 1)?;
        }
        write_tmux_passthrough(out, chunk.as_bytes(), passthrough)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn sixel(
    out: &mut impl Write,
    r: Rect,
    cell: CellSize,
    [red, green, blue, _]: Rgba,
    rgba: &[u8],
    prev: &mut Vec<u8>,
    passthrough: bool,
    scratch: &mut SixelScratch,
) -> Result<()> {
    let geom = CanvasBandGeom {
        origin_col: r.x,
        origin_row: r.y,
        cols: r.width,
        rows: r.height,
        px_w: dimensions(r, cell).0,
        cell_h: cell.1,
    };
    // Strips come from the original `prev`. Each is recorded only once written,
    // so a failed strip and those after it stay dirty for the next frame.
    for strip in compute_dirty_sixel_strips(rgba, prev, geom)? {
        if strip.px_h < u32::from(strip.rows) * u32::from(cell.1) {
            write!(
                out,
                "\x1b[{};{}H\x1b[48;2;{red};{green};{blue}m\x1b[{}X\x1b[0m",
                r.bottom(),
                r.x + 1,
                r.width
            )?;
        }
        emit_sixel_strip_with_scratch(out, rgba, prev, geom, strip, passthrough, scratch)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(rect: Rect) -> RegionSpec {
        RegionSpec {
            rect,
            background: [1, 2, 3, 255],
            kitty_base: KITTY_BAND_ID_BASE,
        }
    }

    #[test]
    fn five_slot_kitty_ranges_match_docx_and_xlsx() {
        let docx = [15000, 15200, 15400, 4300, 15600];
        let xlsx = [15000, 15200, 4300, 15400, 15600];
        for (bases, main, side, main_overflow, side_overflow) in
            [(docx, 3, 2, 75803, 17002), (xlsx, 2, 3, 75802, 17003)]
        {
            let band = |i: usize, n| band_id::<5>(i, bases[i], n);
            assert_eq!(band(main, 9999), 14299);
            assert_eq!(band(main, 10000), main_overflow);
            assert_eq!(band(side, 199), 15599);
            assert_eq!(band(side, 200), side_overflow);
            // Compare every band to the original five-slot allocation.
            for (slot, base) in bases.into_iter().enumerate() {
                let reserved = if slot == main { 10000 } else { 200 };
                for n in 0..=u16::MAX {
                    let expected = if n < reserved {
                        base + u32::from(n)
                    } else {
                        15800 + 6 * u32::from(n) + slot as u32
                    };
                    assert_eq!(band(slot, n), expected);
                }
            }
        }
        assert_eq!(piece_id::<5>(699), 14999);
        assert_eq!(piece_id::<5>(700), 20005);
        assert_eq!(piece_id::<2>(700), 17902);
        assert_eq!(band_id::<2>(1, 15000, 700), 17901);
    }

    #[test]
    fn outside_popup_preserves_only_uncovered_cells() {
        let canvas = Rect::new(3, 5, 10, 6);
        for popup in [
            Rect::ZERO,
            canvas,
            Rect::new(6, 6, 3, 2),
            Rect::new(0, 9, 7, 5),
        ] {
            let pieces = outside_popup(canvas, popup);
            for y in canvas.y..canvas.bottom() {
                for x in canvas.x..canvas.right() {
                    let pos = (x, y).into();
                    let count = pieces.iter().filter(|r| r.contains(pos)).count();
                    assert_eq!(count, usize::from(!popup.contains(pos)));
                }
            }
        }
    }

    #[test]
    fn layout_and_overlay_report_oversize_before_drawing() {
        assert_eq!(surface_bytes((8192, 4096)), Some(128 * 1024 * 1024));
        assert_eq!(surface_bytes((u32::MAX, u32::MAX)), None);
        let mut px = PixelCompositor::<2>::default();
        let small = spec(Rect::new(0, 0, 1, 1));
        let large = spec(Rect::new(0, 0, 8192, 4097));
        assert!(!px.layout([small, large], (1, 1)));
        assert!(px.region(1).is_oversized());
        assert!(px.region_mut(1).overlay_rgba().is_none());
        assert!(px.layout([small, spec(Rect::ZERO)], (1, 1)));
        assert!(!px.region(1).is_oversized());
        assert!(!px.composite_overlay(large.rect, |_| panic!("oversized overlay drawn")));
        assert_eq!(px.region(0).present_rgba(), small.background);
    }

    #[test]
    fn overlays_span_regions_and_leave_opaque_bases_intact() {
        let mut px = PixelCompositor::<2>::default();
        let left = spec(Rect::new(4, 3, 2, 1));
        let right = spec(Rect::new(6, 3, 1, 1));
        assert!(px.layout([left, right], (1, 1)));
        px.region_mut(0).overlay_rgba().unwrap().clear([8, 7, 6, 0]);
        assert_eq!(px.region_mut(0).overlay_bytes(), [8, 7, 6, 255].repeat(2));
        assert!(px.composite_overlay(Rect::new(5, 3, 2, 1), |mut card| {
            card.fill_rect([0., 0., 2., 1.], [255; 4]);
        }));
        assert_eq!(
            px.region(0).present_rgba(),
            [8, 7, 6, 255, 255, 255, 255, 255]
        );
        assert_eq!(px.region(1).present_rgba(), [255; 4]);
        px.reset_overlays();
        assert_eq!(px.region(0).present_rgba(), left.background.repeat(2));
        assert_eq!(px.region(1).present_rgba(), right.background);
    }

    #[test]
    fn kitty_replaces_bands_with_pieces_and_deletes_previous_ids() -> Result<()> {
        let mut px = PixelCompositor::<1>::default();
        let mut tracker = PixelLayerTracker::new();
        let mut out = Vec::new();
        let mut canvas = spec(Rect::new(1, 1, 5, 5));
        assert!(px.layout([canvas], (2, 6)));
        px.set_tmux_passthrough(true);
        assert!(px.tmux_passthrough());
        px.emit(&mut out, Protocol::Kitty, &mut tracker, &[])?;
        assert!(tracker.was_kitty_used());
        assert!(std::str::from_utf8(&out)?.contains("tmux;"));
        assert_eq!(px.placed_bands(0), 2);
        out.clear();
        px.emit(&mut out, Protocol::Kitty, &mut tracker, &[])?;
        assert!(out.is_empty());
        canvas.kitty_base = 15000;
        assert!(px.layout([canvas], (2, 6)));
        px.emit(
            &mut out,
            Protocol::Kitty,
            &mut tracker,
            &[Rect::new(2, 2, 1, 1)],
        )?;
        let output = std::str::from_utf8(&out)?;
        assert!(output.contains("d=I,i=4301,"));
        assert!(output.contains("i=14303,"));
        assert_eq!(px.placed_bands(0), 0);
        assert_eq!(px.piece_count(), 4);
        out.clear();
        px.delete_all_kitty(&mut out)?;
        assert_eq!(px.piece_count(), 0);
        assert_eq!(std::str::from_utf8(&out)?.matches("d=I,i=").count(), 4);
        Ok(())
    }

    /// Records writes and fails the one after `skip` that contains `needle`.
    struct FailOn {
        out: Vec<u8>,
        needle: Vec<u8>,
        skip: usize,
    }

    impl Write for FailOn {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if buf.windows(self.needle.len()).any(|w| w == self.needle) {
                if self.skip == 0 {
                    return Err(std::io::Error::other("closed"));
                }
                self.skip -= 1;
            }
            self.out.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn fail_on(needle: &str, skip: usize) -> FailOn {
        FailOn {
            out: Vec::new(),
            needle: needle.into(),
            skip,
        }
    }

    fn count(out: &[u8], needle: &str) -> usize {
        out.windows(needle.len())
            .filter(|w| *w == needle.as_bytes())
            .count()
    }

    /// One-based (row, column) of every cursor move.
    fn cups(out: &[u8]) -> Vec<(u32, u32)> {
        let text = String::from_utf8_lossy(out);
        let parse = |s: &str| {
            let (row, col) = s.split_once('H')?.0.split_once(';')?;
            Some((row.parse().ok()?, col.parse().ok()?))
        };
        text.split("\x1b[").skip(1).filter_map(parse).collect()
    }

    fn noise(data: &mut [u8]) {
        let mut s = 0x9E37_79B9_u32;
        for b in data {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            *b = (s >> 24) as u8;
        }
    }

    #[test]
    fn sixel_sends_disjoint_strips_and_retries_only_unsent_ones() -> Result<()> {
        // Six-pixel cells make every row its own Sixel band.
        let mut px = PixelCompositor::<1>::default();
        assert!(px.layout([spec(Rect::new(2, 1, 4, 8))], (4, 6)));
        let mut tracker = PixelLayerTracker::new();
        let mut out = Vec::new();
        px.emit(&mut out, Protocol::Sixel, &mut tracker, &[])?;
        assert_eq!(count(&out, "\x1bP"), 1);
        let paint = |px: &mut PixelCompositor<1>, rows: &[u16], color: Rgba| {
            let mut surface = px.region_mut(0).surface();
            for &row in rows {
                surface.fill_rect([0., f32::from(row) * 6., 16., 6.], color);
            }
        };
        paint(&mut px, &[0, 7], [200, 0, 0, 255]);
        out.clear();
        px.emit(&mut out, Protocol::Sixel, &mut tracker, &[])?;
        assert_eq!(count(&out, "\x1bP"), 2);
        assert_eq!(cups(&out), [(2, 3), (9, 3)]);

        paint(&mut px, &[0, 3, 6], [0, 200, 0, 255]);
        let mut failing = fail_on("\x1bP", 1);
        assert!(px
            .emit(&mut failing, Protocol::Sixel, &mut tracker, &[])
            .is_err());
        assert_eq!(count(&failing.out, "\x1bP"), 1);
        out.clear();
        px.emit(&mut out, Protocol::Sixel, &mut tracker, &[])?;
        assert_eq!(count(&out, "\x1bP"), 2);
        assert_eq!(cups(&out), [(5, 3), (8, 3)]);
        out.clear();
        px.emit(&mut out, Protocol::Sixel, &mut tracker, &[])?;
        assert!(out.is_empty());
        Ok(())
    }

    #[test]
    fn kitty_moves_the_cursor_once_per_chunked_image() -> Result<()> {
        for passthrough in [false, true] {
            let mut px = PixelCompositor::<1>::default();
            assert!(px.layout([spec(Rect::new(2, 1, 8, 4))], (10, 20)));
            px.set_tmux_passthrough(passthrough);
            noise(&mut px.region_mut(0).base_rgba);
            let mut out = Vec::new();
            px.emit(
                &mut out,
                Protocol::Kitty,
                &mut PixelLayerTracker::new(),
                &[],
            )?;
            assert!(count(&out, "m=1;") > 1, "a single chunk");
            assert_eq!(cups(&out), [(2, 3)]);
        }
        Ok(())
    }

    #[test]
    fn kitty_records_sent_bands_and_resends_the_rest() -> Result<()> {
        let mut px = PixelCompositor::<1>::default();
        assert!(px.layout([spec(Rect::new(0, 0, 2, 12))], (1, 1)));
        let mut tracker = PixelLayerTracker::new();
        // Transmissions only: a retry also deletes the partly placed first frame.
        let id = |n: u32| format!("a=T,q=2,i={},", KITTY_BAND_ID_BASE + n);
        let sent = |out: &[u8]| [0, 1, 2].map(|n| count(out, &id(n)));
        // A first frame keeps nothing until every band is sent.
        let mut failing = fail_on(&id(1), 0);
        assert!(px
            .emit(&mut failing, Protocol::Kitty, &mut tracker, &[])
            .is_err());
        assert!(px.regions[0].prev_rgba.is_empty());
        let mut out = Vec::new();
        px.emit(&mut out, Protocol::Kitty, &mut tracker, &[])?;
        assert_eq!(sent(&out), [1, 1, 1]);

        px.region_mut(0).surface().clear([9, 9, 9, 255]);
        let mut failing = fail_on(&id(1), 0);
        assert!(px
            .emit(&mut failing, Protocol::Kitty, &mut tracker, &[])
            .is_err());
        let r = &px.regions[0];
        assert_eq!(r.prev_rgba[..32], r.base_rgba[..32]);
        assert_ne!(r.prev_rgba[32..], r.base_rgba[32..]);
        out.clear();
        px.emit(&mut out, Protocol::Kitty, &mut tracker, &[])?;
        assert_eq!(sent(&out), [0, 1, 1]);
        out.clear();
        px.emit(&mut out, Protocol::Kitty, &mut tracker, &[])?;
        assert!(out.is_empty());
        Ok(())
    }

    #[test]
    fn iterm_sends_dirty_bands_and_splits_oversized_ones() -> Result<()> {
        let osc = "]1337;File=";
        let mut px = PixelCompositor::<1>::default();
        assert!(px.layout([spec(Rect::new(0, 0, 3, 12))], (2, 2)));
        let mut tracker = PixelLayerTracker::new();
        let mut out = Vec::new();
        px.emit(&mut out, Protocol::ITerm2, &mut tracker, &[])?;
        assert_eq!(count(&out, osc), 3);
        px.region_mut(0)
            .surface()
            .fill_rect([0., 10., 6., 2.], [9, 9, 9, 255]);
        out.clear();
        px.emit(&mut out, Protocol::ITerm2, &mut tracker, &[])?;
        assert_eq!(count(&out, osc), 1);
        assert_eq!(cups(&out), [(5, 1)]);
        out.clear();
        px.emit(&mut out, Protocol::ITerm2, &mut tracker, &[])?;
        assert!(out.is_empty());

        // A single band whose rows still exceed the tmux payload limit.
        for passthrough in [false, true] {
            let mut px = PixelCompositor::<1>::default();
            assert!(px.layout([spec(Rect::new(0, 0, 120, 4))], (16, 64)));
            px.set_tmux_passthrough(passthrough);
            noise(&mut px.region_mut(0).base_rgba);
            out.clear();
            px.emit(&mut out, Protocol::ITerm2, &mut tracker, &[])?;
            let cups = cups(&out);
            assert_eq!(count(&out, osc), cups.len());
            let rows: Vec<_> = cups.iter().filter(|c| c.1 == 1).map(|c| c.0).collect();
            assert_eq!(rows, [1, 2, 3, 4]);
            assert_eq!(cups.len(), if passthrough { 8 } else { 4 });
        }
        Ok(())
    }

    #[test]
    fn idle_overlay_buffers_are_released_and_rebuilt() -> Result<()> {
        let mut px = PixelCompositor::<1>::default();
        let canvas = spec(Rect::new(0, 0, 4, 4));
        assert!(px.layout([canvas], (2, 2)));
        let overlay = |px: &mut PixelCompositor<1>| {
            assert!(px.composite_overlay(Rect::new(1, 1, 2, 2), |mut card| {
                card.fill_rect([0., 0., 4., 4.], [200, 100, 50, 128]);
            }));
        };
        let mut tracker = PixelLayerTracker::new();
        let mut emit = |px: &mut PixelCompositor<1>| -> Result<Vec<u8>> {
            let mut out = Vec::new();
            px.emit(&mut out, Protocol::Kitty, &mut tracker, &[])?;
            Ok(out)
        };
        overlay(&mut px);
        assert!(!emit(&mut px)?.is_empty());
        let painted = px.region(0).present_rgba().to_vec();
        // Repainting after a reset in the same frame keeps the overlay in use.
        for _ in 0..3 {
            px.reset_overlays();
            overlay(&mut px);
            assert!(emit(&mut px)?.is_empty());
        }
        assert_eq!(px.region(0).present_rgba(), painted);
        assert_eq!((px.overlay_card_idle, px.regions[0].present_idle), (0, 0));
        let card = px.overlay_card.capacity();
        let present = px.regions[0].present_rgba.capacity();
        assert!(card > 0 && present > 0);

        // Two overlay-free frames release both; the base stays on screen.
        px.reset_overlays();
        assert!(!emit(&mut px)?.is_empty());
        assert_eq!(px.overlay_card.capacity(), card);
        assert!(emit(&mut px)?.is_empty());
        assert!(px.overlay_card.is_empty() && px.overlay_card.capacity() <= card);
        assert!(px.regions[0].present_rgba.capacity() <= present);
        assert_eq!(px.region(0).present_rgba(), canvas.background.repeat(64));
        overlay(&mut px);
        assert!(!emit(&mut px)?.is_empty());
        assert_eq!(px.region(0).present_rgba(), painted);
        Ok(())
    }

    #[test]
    fn reused_overlay_card_matches_a_fresh_one() {
        let regions = [spec(Rect::new(0, 0, 2, 2)), spec(Rect::new(4, 0, 2, 2))];
        let mut reused = PixelCompositor::<2>::default();
        assert!(reused.layout(regions, (1, 1)));
        let small = |mut card: PixelSurface<'_>| card.fill_rect([0., 0., 4., 3.], [255, 0, 0, 128]);
        // Partly outside both regions, then wholly inside one.
        for area in [Rect::new(1, 0, 4, 3), Rect::new(0, 0, 2, 2)] {
            assert!(reused.composite_overlay(Rect::new(0, 0, 6, 3), |mut card| {
                card.clear([9, 9, 9, 255]);
            }));
            reused.reset_overlays();
            let mut fresh = PixelCompositor::<2>::default();
            assert!(fresh.layout(regions, (1, 1)));
            assert!(reused.composite_overlay(area, small) && fresh.composite_overlay(area, small));
            for slot in 0..2 {
                assert_eq!(
                    reused.region(slot).present_rgba(),
                    fresh.region(slot).present_rgba()
                );
            }
            assert_ne!(
                fresh.region(0).present_rgba(),
                regions[0].background.repeat(4)
            );
            reused.reset_overlays();
        }
    }

    fn opaque_noise(data: &mut [u8]) {
        noise(data);
        data.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
    }

    #[test]
    fn scrim_matches_fill_rect_source_over_in_every_region() {
        let regions = [spec(Rect::new(0, 0, 3, 2)), spec(Rect::new(3, 0, 2, 2))];
        for scrim in [
            [0, 0, 0, 140],
            [200, 100, 50, 77],
            [9, 9, 9, 255],
            [7, 8, 9, 0],
        ] {
            let mut px = PixelCompositor::<2>::default();
            assert!(px.layout(regions, (2, 3)));
            let want: Vec<_> = (0..2)
                .map(|slot| {
                    let r = px.region_mut(slot);
                    opaque_noise(&mut r.base_rgba);
                    let mut want = r.base_rgba.clone();
                    let (w, h) = dimensions(r.rect, r.cell);
                    PixelSurface::new(&mut want, w, h)
                        .fill_rect([0., 0., w as f32, h as f32], scrim);
                    want
                })
                .collect();
            // The card covers one region, yet the scrim dims both.
            assert!(px.composite_overlay_scrim(Rect::new(0, 0, 1, 1), scrim, |_| {}));
            for (slot, want) in want.iter().enumerate() {
                assert_eq!(px.region(slot).present_rgba(), want, "{scrim:?}");
            }
        }
    }

    #[test]
    fn scrim_dims_composited_drawers_under_the_card() {
        let mut px = PixelCompositor::<1>::default();
        assert!(px.layout([spec(Rect::new(0, 0, 6, 2))], (2, 2)));
        assert!(px.composite_overlay(Rect::new(0, 0, 2, 2), |mut card| {
            card.clear([40, 80, 120, 255]);
        }));
        let mut want = px.region(0).present_rgba().to_vec();
        assert_ne!(want[..4], want[16..20], "drawer differs from the base");
        let mut surface = PixelSurface::new(&mut want, 12, 4);
        surface.fill_rect([0., 0., 12., 4.], [0, 0, 0, 140]);
        surface.fill_rect([8., 0., 4., 4.], [9, 9, 9, 255]);
        assert!(
            px.composite_overlay_scrim(Rect::new(4, 0, 2, 2), [0, 0, 0, 140], |mut card| {
                card.clear([9, 9, 9, 255]);
            })
        );
        assert_eq!(px.region(0).present_rgba(), want);
    }

    #[test]
    fn scrim_refuses_oversize_and_mixed_cells_before_dimming() {
        let mut px = PixelCompositor::<2>::default();
        let right = spec(Rect::new(2, 0, 2, 2));
        assert!(px.layout([spec(Rect::new(0, 0, 2, 2)), right], (2, 2)));
        assert!(px.composite_overlay(Rect::new(0, 0, 1, 1), |mut card| card.clear([9; 4])));
        let scrim = [0, 0, 0, 140];
        let drawn = |_: PixelSurface<'_>| panic!("refused overlay drawn");
        let presents =
            |px: &PixelCompositor<2>| px.regions.each_ref().map(|r| r.present_rgba.clone());
        let before = presents(&px);
        assert!(!px.composite_overlay_scrim(Rect::new(0, 0, 4096, 4096), scrim, drawn));
        assert!(px.composite_overlay_scrim(Rect::new(9, 9, 2, 2), scrim, drawn));
        assert_eq!(presents(&px), before);

        assert!(px
            .region_mut(1)
            .resize(right.rect, (3, 3), right.background));
        let before = presents(&px);
        assert!(!px.composite_overlay_scrim(Rect::new(1, 0, 2, 1), scrim, drawn));
        assert!(!px.composite_overlay(Rect::new(1, 0, 2, 1), drawn));
        assert_eq!(presents(&px), before);
    }

    #[test]
    fn card_covering_a_region_writes_it_back_without_seeding() {
        let mut px = PixelCompositor::<2>::default();
        let partial = spec(Rect::new(3, 1, 3, 2));
        assert!(px.layout([spec(Rect::new(1, 1, 2, 2)), partial], (2, 2)));
        opaque_noise(&mut px.region_mut(0).base_rgba);
        let color = [200, 100, 50, 128];
        let mut want = px.region(0).base_rgba.clone();
        PixelSurface::new(&mut want, 4, 4).fill_rect([1., 1., 2., 2.], color);
        assert!(px.composite_overlay(Rect::new(0, 0, 4, 4), |mut card| {
            card.fill_rect([3., 3., 2., 2.], color);
        }));
        assert_eq!(px.region(0).present_rgba(), want);
        assert_eq!(px.region(1).present_rgba(), partial.background.repeat(24));
    }

    #[test]
    fn sixel_and_iterm_emit_only_dirty_frames() -> Result<()> {
        let mut px = PixelCompositor::<1>::default();
        assert!(px.layout([spec(Rect::new(0, 0, 4, 3))], (4, 13)));
        let mut tracker = PixelLayerTracker::new();
        for protocol in [Protocol::Sixel, Protocol::ITerm2] {
            let mut out = Vec::new();
            px.emit(&mut out, protocol, &mut tracker, &[])?;
            assert!(!out.is_empty());
            out.clear();
            px.emit(&mut out, protocol, &mut tracker, &[])?;
            assert!(out.is_empty());
        }
        Ok(())
    }
}
