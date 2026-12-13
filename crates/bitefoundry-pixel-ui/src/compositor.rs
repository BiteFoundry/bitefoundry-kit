//! Paint cell-aligned regions, composite overlays back to front, then emit
//! the visible pixels outside any cell-rendered popups.
use crate::surface::{PixelSurface, Rgba};
use anyhow::Result;
use bitefoundry_media::{
    compute_dirty_sixel_strip, compute_sixel_safe_pixel_height,
    delete_kitty_image_with_passthrough as delete, emit_sixel_strip_with_passthrough,
    encode_iterm2_rgba, encode_kitty_band_rgba, write_tmux_passthrough, CanvasBandGeom,
    PixelLayerTracker, TerminalImageProtocol as Protocol, KITTY_BAND_ID_BASE, KITTY_BAND_ROWS,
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
            );
        }
        if *rgba == self.prev_rgba {
            return Ok(());
        }
        if protocol == Protocol::Kitty {
            let row_bytes = rgba.len() / usize::from(r.height);
            for row in (0..r.height).step_by(KITTY_BAND_ROWS.into()) {
                let n = row / KITTY_BAND_ROWS;
                let band = Rect::new(
                    r.x,
                    r.y + row,
                    r.width,
                    (r.height - row).min(KITTY_BAND_ROWS),
                );
                let range =
                    usize::from(row) * row_bytes..usize::from(row + band.height) * row_bytes;
                if self.prev_rgba.get(range.clone()) != Some(&rgba[range.clone()]) {
                    image(
                        out,
                        band,
                        self.cell,
                        &rgba[range],
                        Some(band_id::<N>(slot, self.kitty_base, n)),
                        tracker,
                        passthrough,
                    )?;
                    self.bands = self.bands.max(n + 1);
                }
            }
        } else {
            image(out, r, self.cell, rgba, None, tracker, passthrough)?;
        }
        self.prev_rgba.clone_from(rgba);
        Ok(())
    }
}

pub struct PixelCompositor<const N: usize> {
    regions: [PixelRegion; N],
    cuts: Vec<Rect>,
    pieces: u32,
    protocol: Option<Protocol>,
    tmux_passthrough: bool,
}

impl<const N: usize> Default for PixelCompositor<N> {
    fn default() -> Self {
        Self {
            regions: std::array::from_fn(|_| PixelRegion::default()),
            cuts: Vec::new(),
            pieces: 0,
            protocol: None,
            tmux_passthrough: false,
        }
    }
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

    /// Draw once in card-local coordinates, seeded with the opaque pixels beneath it.
    /// Include shadow padding in the cell bounds. Only intersected regions need a copy.
    /// Returns false if the card exceeds the RGBA limit.
    #[must_use]
    pub fn composite_overlay(&mut self, area: Rect, draw: impl FnOnce(PixelSurface<'_>)) -> bool {
        let Some(first) = self.regions.first() else {
            return true;
        };
        let (w, h) = dimensions(area, first.cell);
        let Some(bytes) = surface_bytes((w, h)) else {
            return false;
        };
        if bytes == 0 || !self.regions.iter().any(|r| r.rect.intersects(area)) {
            return true;
        }
        let mut card = vec![0; bytes];
        for region in &self.regions {
            let clip = region.rect.intersection(area);
            if clip.is_empty() {
                continue;
            }
            copy_rows(
                region.present_rgba(),
                region.rect,
                &mut card,
                area,
                clip,
                region.cell,
            );
        }
        draw(PixelSurface::new(&mut card, w, h));
        for region in &mut self.regions {
            let clip = region.rect.intersection(area);
            if !clip.is_empty() {
                let rect = region.rect;
                let cell = region.cell;
                copy_rows(&card, area, region.overlay_bytes(), rect, clip, cell);
            }
        }
        true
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
            }
        }
        let mut next = 0;
        for (slot, r) in self.regions.iter_mut().enumerate() {
            r.previous = (r.rect, r.cell, r.kitty_base);
            if r.rect.is_empty() {
                continue;
            }
            if !cuts.iter().any(|c| r.rect.intersects(*c)) {
                r.emit_normal::<N>(out, protocol, slot, tracker, passthrough)?;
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
                    let mut data = vec![0; bytes];
                    copy_rows(r.present_rgba(), r.rect, &mut data, piece, piece, r.cell);
                    if protocol == Protocol::Sixel {
                        let bg = r.background;
                        let mut prev = Vec::new();
                        sixel(out, piece, r.cell, bg, &data, &mut prev, passthrough)?;
                    } else {
                        let kitty = (protocol == Protocol::Kitty).then(|| piece_id::<N>(next));
                        image(out, piece, r.cell, &data, kitty, tracker, passthrough)?;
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
    for (i, chunk) in payload.split_inclusive("\x1b\\").enumerate() {
        if !passthrough || i == 0 {
            write!(out, "\x1b[{};{}H", r.y + 1, r.x + 1)?;
        }
        write_tmux_passthrough(out, chunk.as_bytes(), passthrough)?;
    }
    Ok(())
}

fn sixel(
    out: &mut impl Write,
    r: Rect,
    cell: CellSize,
    [red, green, blue, _]: Rgba,
    rgba: &[u8],
    prev: &mut Vec<u8>,
    passthrough: bool,
) -> Result<()> {
    let geom = CanvasBandGeom {
        origin_col: r.x,
        origin_row: r.y,
        cols: r.width,
        rows: r.height,
        px_w: dimensions(r, cell).0,
        cell_h: cell.1,
    };
    if let Some(strip) = compute_dirty_sixel_strip(rgba, prev, geom)? {
        if strip.px_h < u32::from(strip.rows) * u32::from(cell.1) {
            write!(
                out,
                "\x1b[{};{}H\x1b[48;2;{red};{green};{blue}m\x1b[{}X\x1b[0m",
                r.bottom(),
                r.x + 1,
                r.width
            )?;
        }
        emit_sixel_strip_with_passthrough(out, rgba, prev, geom, strip, passthrough)?;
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
