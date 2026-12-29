//! cosmic-text glue: logical-px layout, HiDPI glyph snapping, atlas-backed glyph instances.

use cosmic_text::{
    Attrs, AttrsList, Buffer, BufferLine, CacheKey, Cursor, Family, FontSystem, LayoutGlyph,
    LayoutRun, LineEnding, Metrics, Scroll, Shaping, SwashCache,
};

use crate::atlas::{Atlas, Raster};
use crate::gpu::GlyphInstance;

struct Queued {
    key: CacheKey,
    x: i32,
    y: i32,
    fg_rgba: [f32; 4],
    clip_rect: [f32; 4],
    /// Queued by `queue_overlay`: drawn over the rest of the frame.
    overlay: bool,
}

pub struct TextSystem {
    pub fonts: FontSystem,
    cache: SwashCache,
    queued: Vec<Queued>,
}

impl Default for TextSystem {
    fn default() -> Self {
        let mut fonts = FontSystem::new();
        // cosmic-text's default monospace family is not installed on Windows or macOS, and its
        // fallback there can be a legacy CJK font (which draws `\` as a won sign).
        if cfg!(windows) {
            fonts.db_mut().set_monospace_family("Consolas");
        } else if cfg!(target_os = "macos") {
            fonts.db_mut().set_monospace_family("Menlo");
        }
        // Warm CJK/Hangul/emoji fallback faces once at startup so the first interactive frame
        // never stalls scanning/mmapping system fallback fonts.
        let mut warm = Buffer::new(&mut fonts, Metrics::new(15.0, 22.0));
        for attrs in [Attrs::new(), Attrs::new().family(Family::Monospace)] {
            warm.set_text("A한漢😊", &attrs, Shaping::Advanced, None);
            warm.shape_until_scroll(&mut fonts, false);
        }
        Self {
            fonts,
            cache: SwashCache::new(),
            queued: Vec::new(),
        }
    }
}

impl TextSystem {
    /// Queues the shaped, visible glyphs of `buffer` for this frame. Layout stays in logical px;
    /// `origin` (physical px, chosen per glyph) and `scale` go through `LayoutGlyph::physical`,
    /// so the raster size and subpixel bin of the cache key match the display scale.
    pub fn queue(
        &mut self,
        buffer: &Buffer,
        scale: f32,
        fg_rgba: [f32; 4],
        clip_rect: [f32; 4],
        origin: impl FnMut(&LayoutRun, &LayoutGlyph) -> (f32, f32),
    ) {
        self.queue_layer(buffer, scale, fg_rgba, clip_rect, false, origin);
    }

    /// The same for the overlay layer (a modal sheet): `resolve_layered` gives its glyphs
    /// apart from the rest, to be drawn over everything else of the frame.
    pub fn queue_overlay(
        &mut self,
        buffer: &Buffer,
        scale: f32,
        fg_rgba: [f32; 4],
        clip_rect: [f32; 4],
        origin: impl FnMut(&LayoutRun, &LayoutGlyph) -> (f32, f32),
    ) {
        self.queue_layer(buffer, scale, fg_rgba, clip_rect, true, origin);
    }

    fn queue_layer(
        &mut self,
        buffer: &Buffer,
        scale: f32,
        fg_rgba: [f32; 4],
        clip_rect: [f32; 4],
        overlay: bool,
        mut origin: impl FnMut(&LayoutRun, &LayoutGlyph) -> (f32, f32),
    ) {
        for run in buffer.layout_runs() {
            let line_y = (run.line_y * scale).round() as i32;
            for glyph in run.glyphs {
                let physical = glyph.physical(origin(&run, glyph), scale);
                self.queued.push(Queued {
                    key: physical.cache_key,
                    x: physical.x,
                    y: physical.y + line_y,
                    fg_rgba,
                    clip_rect,
                    overlay,
                });
            }
        }
    }

    /// Resolves every queued glyph in the atlas first, then emits the instances with final UVs.
    pub fn resolve(&mut self, atlas: &mut Atlas<CacheKey>) -> Vec<GlyphInstance> {
        let (mut glyphs, overlay) = self.resolve_layered(atlas);
        glyphs.extend(overlay);
        glyphs
    }

    /// `resolve`, with the glyphs of the overlay layer apart: `(frame, overlay)`. Both layers
    /// are resolved by one `Atlas::prepare`, so the atlas holds the glyphs of both at once.
    pub fn resolve_layered(
        &mut self,
        atlas: &mut Atlas<CacheKey>,
    ) -> (Vec<GlyphInstance>, Vec<GlyphInstance>) {
        let keys: Vec<CacheKey> = self.queued.iter().map(|q| q.key).collect();
        let (fonts, cache) = (&mut self.fonts, &mut self.cache);
        atlas.prepare(&keys, |key| {
            cache
                .get_image_uncached(fonts, key)
                .as_ref()
                .and_then(Raster::from_swash)
        });
        let (mut frame, mut overlay) = (Vec::new(), Vec::new());
        for q in self.queued.drain(..) {
            let Some(slot) = atlas.get(q.key) else {
                continue;
            };
            let layer = if q.overlay { &mut overlay } else { &mut frame };
            layer.push(GlyphInstance {
                pos: [(q.x + slot.left) as f32, (q.y - slot.top) as f32],
                size: [slot.width as f32, slot.height as f32],
                uv_rect: [
                    slot.x as f32,
                    slot.y as f32,
                    slot.width as f32,
                    slot.height as f32,
                ],
                fg_rgba: q.fg_rgba,
                clip_rect: q.clip_rect,
                is_color: slot.is_color as u32,
            });
        }
        (frame, overlay)
    }

    /// Advance of one monospace cell in logical px.
    pub fn cell_width(&mut self, metrics: Metrics, attrs: &Attrs) -> f32 {
        let mut buffer = Buffer::new(&mut self.fonts, metrics);
        buffer.set_text("M", attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        let glyph = buffer
            .layout_runs()
            .next()
            .and_then(|run| run.glyphs.first());
        glyph.expect("the monospace font shapes 'M'").w
    }
}

/// Left edge of monospace cell `index` in physical px. Computed from the index, never by
/// adding rounded cell widths, so the error does not accumulate across a row.
pub fn cell_x(origin: f32, index: usize, cell_width: f32, scale: f32) -> f32 {
    (origin + index as f32 * cell_width * scale).round()
}

/// Incrementally syncs `\n`-delimited `text` into an `Advanced`-shaping `buffer`, keeping
/// unchanged lines' cached shaping and the current scroll position intact instead of discarding
/// all lines via `Buffer::set_text`.
pub fn sync_lines(buffer: &mut Buffer, text: &str, attrs: &Attrs) -> bool {
    sync_lines_inner(buffer, text, attrs, None)
}

/// Terminal-specific variant of [`sync_lines`] that uses `mono` for ASCII spans and `non_ascii`
/// (e.g. sans-serif) for non-ASCII UTF-8 spans. This avoids `cosmic-text`'s `O(M)` monospace
/// font-fallback scan into legacy CJK fonts while keeping exact monospace ASCII and cell-grid
/// positioning.
pub fn sync_terminal_lines(
    buffer: &mut Buffer,
    text: &str,
    mono: &Attrs,
    non_ascii: &Attrs,
) -> bool {
    sync_lines_inner(buffer, text, mono, Some(non_ascii))
}

fn line_attrs(part: &str, base: &Attrs, non_ascii: Option<&Attrs>) -> AttrsList {
    let mut list = AttrsList::new(base);
    if let Some(fallback) = non_ascii {
        let bytes = part.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if !bytes[i].is_ascii() {
                let start = i;
                while i < bytes.len() && !bytes[i].is_ascii() {
                    i += 1;
                }
                list.add_span(start..i, fallback);
            } else {
                i += 1;
            }
        }
    }
    list
}

fn sync_lines_inner(
    buffer: &mut Buffer,
    text: &str,
    attrs: &Attrs,
    non_ascii: Option<&Attrs>,
) -> bool {
    let mut changed = false;
    let mut count = 0;
    let mut parts = text.split('\n').peekable();
    while let Some(part) = parts.next() {
        let ending = if parts.peek().is_some() {
            LineEnding::Lf
        } else {
            LineEnding::None
        };
        if let Some(line) = buffer.lines.get_mut(count) {
            if line.text() != part
                || line.ending() != ending
                || line.attrs_list().defaults() != *attrs
            {
                changed |= line.set_text(part, ending, line_attrs(part, attrs, non_ascii));
            }
        } else {
            buffer.lines.push(BufferLine::new(
                part,
                ending,
                line_attrs(part, attrs, non_ascii),
                Shaping::Advanced,
            ));
            changed = true;
        }
        count += 1;
    }
    if buffer.lines.len() > count {
        buffer.lines.truncate(count);
        changed = true;
    }
    if buffer.scroll().line >= count {
        buffer.set_scroll(Scroll::new(count.saturating_sub(1), 0.0, 0.0));
        changed = true;
    }
    if changed {
        buffer.set_redraw(true);
    }
    changed
}

/// Byte offset in `text` (lines broken by `\n` only) -> cosmic-text cursor.
pub fn cursor_at(text: &str, offset: usize) -> Cursor {
    let line_start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    Cursor::new(
        text[..line_start].matches('\n').count(),
        offset - line_start,
    )
}

/// cosmic-text cursor -> byte offset in `text` (lines broken by `\n` only).
pub fn offset_at(text: &str, cursor: Cursor) -> usize {
    text.split('\n')
        .take(cursor.line)
        .map(|line| line.len() + 1)
        .sum::<usize>()
        + cursor.index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_boundaries_do_not_accumulate_rounding_error() {
        // 8.5 px cells at 150% are 12.75 physical px; adding a rounded 13 px per cell would
        // drift by a whole cell-quarter each step (3, 16, 29, 42, 55 ...).
        let xs: Vec<f32> = (0..5).map(|i| cell_x(3.0, i, 8.5, 1.5)).collect();
        assert_eq!(xs, [3.0, 16.0, 29.0, 41.0, 54.0]);
        assert_eq!(cell_x(3.0, 200, 8.5, 1.5), 2553.0);
    }

    #[test]
    fn overlay_glyphs_resolve_apart_from_the_frame_in_one_atlas_pass() {
        let mut ts = TextSystem::default();
        let mut atlas = Atlas::default();
        let line = |ts: &mut TextSystem, text: &str| {
            let mut buffer = Buffer::new(&mut ts.fonts, Metrics::new(15.0, 22.0));
            buffer.set_text(text, &Attrs::new(), Shaping::Advanced, None);
            buffer.shape_until_scroll(&mut ts.fonts, false);
            buffer
        };
        let (under, over) = (line(&mut ts, "ab"), line(&mut ts, "abc"));
        let (ink, sheet, clip) = ([0.0, 0.0, 0.0, 1.0], [1.0; 4], [0.0, 0.0, 99.0, 99.0]);
        ts.queue(&under, 1.0, ink, clip, |_, _| (0.0, 0.0));
        ts.queue_overlay(&over, 1.0, sheet, clip, |_, _| (0.0, 0.0));
        ts.queue(&under, 1.0, ink, clip, |_, _| (0.0, 30.0));
        let (frame, overlay) = ts.resolve_layered(&mut atlas);
        // Each layer has its own glyphs, whatever their color and the order they were queued in.
        assert_eq!((frame.len(), overlay.len()), (4, 3));
        assert!(frame.iter().all(|glyph| glyph.fg_rgba == ink));
        assert!(overlay.iter().all(|glyph| glyph.fg_rgba == sheet));
        // `a` and `b` are in both layers and in the atlas once: one slot, the same UVs.
        assert_eq!(frame[0].uv_rect, overlay[0].uv_rect);
        assert_eq!(frame[1].uv_rect, overlay[1].uv_rect);
        // `resolve` gives one list as before, the overlay's glyphs last.
        ts.queue_overlay(&over, 1.0, sheet, clip, |_, _| (0.0, 0.0));
        ts.queue(&under, 1.0, ink, clip, |_, _| (0.0, 0.0));
        let all = ts.resolve(&mut atlas);
        assert_eq!(all.len(), 5);
        assert!(all[..2].iter().all(|glyph| glyph.fg_rgba == ink));
        assert!(ts.resolve(&mut atlas).is_empty());
    }

    #[test]
    fn offsets_and_cursors_round_trip() {
        let text = "한글\n\nab👍";
        for offset in (0..=text.len()).filter(|&i| text.is_char_boundary(i)) {
            assert_eq!(offset_at(text, cursor_at(text, offset)), offset);
        }
        assert_eq!(cursor_at(text, 7), Cursor::new(1, 0));
        assert_eq!(cursor_at(text, text.len()), Cursor::new(2, 6));
    }

    #[test]
    fn sync_lines_matches_set_text_and_keeps_unchanged_lines_shaped() {
        let mut ts = TextSystem::default();
        let attrs = Attrs::new();
        let mut inc = Buffer::new(&mut ts.fonts, Metrics::new(15.0, 22.0));
        let mut full = Buffer::new(&mut ts.fonts, Metrics::new(15.0, 22.0));
        for sample in [
            "",
            "한글",
            "한글\n",
            "first\nsecond\nthird",
            "first\nsecond!\nthird",
            "first",
        ] {
            sync_lines(&mut inc, sample, &attrs);
            full.set_text(sample, &attrs, Shaping::Advanced, None);
            let inc_lines: Vec<(&str, LineEnding)> =
                inc.lines.iter().map(|l| (l.text(), l.ending())).collect();
            let full_lines: Vec<(&str, LineEnding)> =
                full.lines.iter().map(|l| (l.text(), l.ending())).collect();
            assert_eq!(inc_lines, full_lines, "mismatch for {sample:?}");
            inc.shape_until_scroll(&mut ts.fonts, false);
            if sample == "first\nsecond\nthird" {
                assert!(inc.lines[0].shape_opt().is_some());
                // Editing only line 1 must leave line 0's cached shaping untouched.
                sync_lines(&mut inc, "first\nsecond!\nthird", &attrs);
                assert!(inc.lines[0].shape_opt().is_some());
                assert!(inc.lines[1].shape_opt().is_none());
            }
        }
        // S01: 88-line trailing-LF fixture, scrolled near bottom, then truncated and scrolled back.
        let mut big = String::new();
        for i in 0..88 {
            big.push_str(&format!("line {i:02} 한글 테스트\n"));
        }
        inc.set_size(Some(600.0), Some(200.0));
        sync_lines(&mut inc, &big, &attrs);
        assert_eq!(inc.lines.len(), 89);
        assert_eq!(inc.lines[88].text(), "");
        assert_eq!(inc.lines[88].ending(), LineEnding::None);
        inc.set_scroll(Scroll::new(76, 0.0, 0.0));
        inc.shape_until_cursor(&mut ts.fonts, Cursor::new(88, 0), false);
        assert!(inc.scroll().line >= 70);
        sync_lines(&mut inc, "short\n", &attrs);
        assert_eq!(inc.lines.len(), 2);
        assert!(inc.scroll().line < inc.lines.len());
        inc.shape_until_cursor(&mut ts.fonts, Cursor::new(0, 0), false);
        assert_eq!(inc.scroll().line, 0);
    }

    #[test]
    fn sync_terminal_lines_splits_ascii_and_non_ascii_spans() {
        let mut ts = TextSystem::default();
        let mono = Attrs::new().family(Family::Monospace);
        let fallback = Attrs::new();
        let mut buf = Buffer::new(&mut ts.fonts, Metrics::new(15.0, 22.0));
        sync_terminal_lines(&mut buf, "abc 한글 123\nplain", &mono, &fallback);
        assert_eq!(buf.lines.len(), 2);
        let spans = buf.lines[0].attrs_list();
        assert_eq!(spans.get_span(0).family, Family::Monospace);
        assert_eq!(spans.get_span(4).family, Family::SansSerif);
        assert_eq!(spans.get_span(11).family, Family::Monospace);
        buf.shape_until_scroll(&mut ts.fonts, false);
        assert!(buf.lines[0].shape_opt().is_some());
        // Updating only line 1 preserves line 0's cached shaping.
        sync_terminal_lines(&mut buf, "abc 한글 123\nplain!", &mono, &fallback);
        assert!(buf.lines[0].shape_opt().is_some());
        assert!(buf.lines[1].shape_opt().is_none());
    }

    #[test]
    fn resolve_rasterizes_glyphs_without_populating_unbounded_swash_image_cache() {
        let mut ts = TextSystem::default();
        let mut atlas = Atlas::default();
        let attrs = Attrs::new();
        let mut buf = Buffer::new(&mut ts.fonts, Metrics::new(15.0, 22.0));
        buf.set_text("Hello 한글 123", &attrs, Shaping::Advanced, None);
        buf.shape_until_scroll(&mut ts.fonts, false);
        ts.queue(&buf, 1.0, [1.0; 4], [0.0, 0.0, 500.0, 500.0], |_, _| (0.0, 0.0));
        let glyphs = ts.resolve(&mut atlas);
        assert!(!glyphs.is_empty(), "atlas should still resolve visible glyphs");
        assert!(
            ts.cache.image_cache.is_empty(),
            "SwashCache::image_cache must stay empty when Atlas owns rasterized glyphs"
        );
    }
}
