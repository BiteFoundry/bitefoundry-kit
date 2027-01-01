//! cosmic-text glue: logical-px layout, HiDPI glyph snapping, atlas-backed glyph instances.

use std::collections::HashMap;
use std::sync::Arc;

use cosmic_text::{
    Attrs, AttrsList, Buffer, BufferLine, Cursor, Family, FontSystem, LayoutGlyph, LayoutRun,
    LineEnding, Metrics, Scroll, Shaping, Style, SwashCache, Weight, fontdb,
};

use crate::atlas::{Atlas, AtlasKey, Raster, SpriteKey};
use crate::gpu::GlyphInstance;

struct Queued {
    key: AtlasKey,
    x: i32,
    y: i32,
    fg_rgba: [f32; 4],
    clip_rect: [f32; 4],
    layer: u8,
}

type Rasterize = dyn Fn() -> Raster + Send + Sync;

pub struct TextSystem {
    pub fonts: FontSystem,
    cache: SwashCache,
    queued: Vec<Queued>,
    /// How to draw the sprites queued for this frame, for those the atlas does not hold.
    sprites: HashMap<SpriteKey, Box<Rasterize>>,
}

impl Default for TextSystem {
    fn default() -> Self {
        Self::with_fonts(&[], None, None)
    }
}

/// The monospace family of this platform. cosmic-text's default is not installed on Windows or
/// macOS, and its fallback there can be a legacy CJK font (which draws `\` as a won sign).
fn platform_monospace(db: &fontdb::Database) -> Option<String> {
    if cfg!(windows) {
        Some("Consolas".to_owned())
    } else if cfg!(target_os = "macos") {
        Some("Menlo".to_owned())
    } else {
        // `FontSystem` overwrites the alias that fontdb read from fontconfig; read it again.
        let mut system = fontdb::Database::new();
        system.load_system_fonts();
        upright_monospace(db, system.family_name(&Family::Monospace))
    }
}

/// `alias` if it has an upright regular face, or else another family that has one. Without such
/// a family cosmic-text takes the first monospace face it finds, which can be an oblique one.
fn upright_monospace(db: &fontdb::Database, alias: &str) -> Option<String> {
    let upright = || {
        db.faces().filter(|face| {
            face.monospaced
                && face.style == Style::Normal
                && face.weight == Weight::NORMAL
                && !face.post_script_name.contains("Emoji")
        })
    };
    [alias, "Noto Sans Mono", "DejaVu Sans Mono"]
        .into_iter()
        .find(|name| upright().any(|face| face.families.iter().any(|(family, _)| family == name)))
        .map(str::to_owned)
        .or_else(|| Some(upright().next()?.families.first()?.0.clone()))
}

impl TextSystem {
    /// A text system that also has `extra_fonts` (the bytes of font files an app bundles), with
    /// the families to use for `Family::SansSerif` and `Family::Monospace`. `None` keeps the
    /// default of the platform. With a bundled font, no font needs to be installed.
    pub fn with_fonts(
        extra_fonts: &[&[u8]],
        sans_family: Option<&str>,
        mono_family: Option<&str>,
    ) -> Self {
        let extra = extra_fonts
            .iter()
            .map(|font| fontdb::Source::Binary(Arc::new(font.to_vec())));
        Self::warmed(FontSystem::new_with_fonts(extra), sans_family, mono_family)
    }

    fn warmed(mut fonts: FontSystem, sans_family: Option<&str>, mono_family: Option<&str>) -> Self {
        if let Some(family) = sans_family {
            fonts.db_mut().set_sans_serif_family(family);
        }
        let mono = mono_family.map(str::to_owned);
        if let Some(family) = mono.or_else(|| platform_monospace(fonts.db())) {
            fonts.db_mut().set_monospace_family(family);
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
            sprites: HashMap::new(),
        }
    }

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
        self.queue_layer(0, buffer, scale, fg_rgba, clip_rect, origin);
    }

    /// The same for the overlay layer (a modal sheet), which is layer 1: `resolve_layered` gives
    /// its glyphs apart from the rest, to be drawn over everything else of the frame.
    pub fn queue_overlay(
        &mut self,
        buffer: &Buffer,
        scale: f32,
        fg_rgba: [f32; 4],
        clip_rect: [f32; 4],
        origin: impl FnMut(&LayoutRun, &LayoutGlyph) -> (f32, f32),
    ) {
        self.queue_layer(1, buffer, scale, fg_rgba, clip_rect, origin);
    }

    /// The same for any layer of `Gpu::render_layers`: 0 is the bottom one.
    pub fn queue_layer(
        &mut self,
        layer: u8,
        buffer: &Buffer,
        scale: f32,
        fg_rgba: [f32; 4],
        clip_rect: [f32; 4],
        mut origin: impl FnMut(&LayoutRun, &LayoutGlyph) -> (f32, f32),
    ) {
        for run in buffer.layout_runs() {
            let line_y = (run.line_y * scale).round() as i32;
            for glyph in run.glyphs {
                let physical = glyph.physical(origin(&run, glyph), scale);
                self.queued.push(Queued {
                    key: AtlasKey::Glyph(physical.cache_key),
                    x: physical.x,
                    y: physical.y + line_y,
                    fg_rgba,
                    clip_rect,
                    layer,
                });
            }
        }
    }

    /// Queues a sprite with its top left corner at `pos` (physical px), among the glyphs of
    /// `layer`. A mask is drawn in `tint`; of a color raster (premultiplied) only the alpha of
    /// `tint` applies. `raster` runs in `resolve`, and only if the atlas does not hold `key`.
    pub fn queue_sprite(
        &mut self,
        layer: u8,
        key: SpriteKey,
        pos: [f32; 2],
        tint: [f32; 4],
        clip_rect: [f32; 4],
        raster: impl Fn() -> Raster + Send + Sync + 'static,
    ) {
        self.sprites.entry(key).or_insert_with(|| Box::new(raster));
        self.queued.push(Queued {
            key: AtlasKey::Sprite(key),
            x: pos[0].round() as i32,
            y: pos[1].round() as i32,
            fg_rgba: tint,
            clip_rect,
            layer,
        });
    }

    /// Resolves every queued glyph and sprite in the atlas first, then emits the instances with
    /// final UVs, the lowest layer first.
    pub fn resolve(&mut self, atlas: &mut Atlas<AtlasKey>) -> Vec<GlyphInstance> {
        self.resolve_layers(atlas).into_iter().flatten().collect()
    }

    /// `resolve` for `Gpu::render_with_overlay`: `(frame, overlay)`, the overlay being layer 1
    /// and any above it.
    pub fn resolve_layered(
        &mut self,
        atlas: &mut Atlas<AtlasKey>,
    ) -> (Vec<GlyphInstance>, Vec<GlyphInstance>) {
        let mut layers = self.resolve_layers(atlas).into_iter();
        let frame = layers.next().unwrap_or_default();
        (frame, layers.flatten().collect())
    }

    /// `resolve`, with the glyphs of each layer apart, up to the highest one queued; a layer
    /// without glyphs is empty. All layers are resolved by one `Atlas::prepare`, so the atlas
    /// holds the glyphs of all of them at once.
    pub fn resolve_layers(&mut self, atlas: &mut Atlas<AtlasKey>) -> Vec<Vec<GlyphInstance>> {
        let keys: Vec<AtlasKey> = self.queued.iter().map(|q| q.key).collect();
        let (fonts, cache) = (&mut self.fonts, &mut self.cache);
        let sprites = std::mem::take(&mut self.sprites);
        atlas.prepare(&keys, |key| match key {
            AtlasKey::Glyph(key) => cache
                .get_image_uncached(fonts, key)
                .as_ref()
                .and_then(Raster::from_swash),
            AtlasKey::Sprite(key) => Some(sprites[&key]()),
        });
        let count = self.queued.iter().map(|q| usize::from(q.layer) + 1).max();
        let mut layers = vec![Vec::new(); count.unwrap_or(0)];
        for q in self.queued.drain(..) {
            let Some(slot) = atlas.get(q.key) else {
                continue;
            };
            layers[usize::from(q.layer)].push(GlyphInstance {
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
        layers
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
    fn a_bundled_font_is_enough_where_no_font_is_installed() {
        // Stands in for the file an app bundles: the font this machine draws an `A` with.
        let mut ts = TextSystem::default();
        let mut buffer = Buffer::new(&mut ts.fonts, Metrics::new(15.0, 22.0));
        buffer.set_text("A", &Attrs::new(), Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut ts.fonts, false);
        let id = buffer.layout_runs().next().unwrap().glyphs[0].font_id;
        let family = ts.fonts.db().face(id).unwrap().families[0].0.clone();
        let bytes = ts.fonts.db().with_face_data(id, |data, _| data.to_vec());
        let bytes = bytes.unwrap();
        let mono = Attrs::new().family(Family::Monospace);

        let mut db = fontdb::Database::new();
        db.load_font_data(bytes.clone());
        let bare = FontSystem::new_with_locale_and_db("en-US".to_owned(), db);
        let mut ts = TextSystem::warmed(bare, Some(&family), None);
        assert!(ts.cell_width(Metrics::new(15.0, 22.0), &mono) > 0.0);

        let installed = TextSystem::default().fonts.db().len();
        let mut ts = TextSystem::with_fonts(&[&bytes], Some(&family), Some(&family));
        let db = ts.fonts.db();
        assert!(db.len() > installed);
        assert_eq!(db.family_name(&Family::SansSerif), family);
        assert_eq!(db.family_name(&Family::Monospace), family);
        assert!(ts.cell_width(Metrics::new(15.0, 22.0), &mono) > 0.0);
    }

    #[test]
    fn monospace_is_the_alias_of_the_system_unless_that_has_no_upright_face() {
        let db = |faces: &[(&str, Style)]| {
            let mut db = fontdb::Database::new();
            for &(family, style) in faces {
                db.push_face_info(fontdb::FaceInfo {
                    id: fontdb::ID::dummy(),
                    source: fontdb::Source::Binary(Arc::new([])),
                    index: 0,
                    families: vec![(family.to_owned(), fontdb::Language::English_UnitedStates)],
                    post_script_name: family.replace(' ', ""),
                    style,
                    weight: Weight::NORMAL,
                    stretch: fontdb::Stretch::Normal,
                    monospaced: true,
                });
            }
            db
        };
        let (upright, oblique) = (Style::Normal, Style::Oblique);
        let all = db(&[
            ("DejaVu Sans Mono", oblique),
            ("DejaVu Sans Mono", upright),
            ("Hack", upright),
            ("Slanted", oblique),
        ]);
        assert_eq!(upright_monospace(&all, "Hack").unwrap(), "Hack");
        for alias in ["Slanted", "Not Installed"] {
            assert_eq!(upright_monospace(&all, alias).unwrap(), "DejaVu Sans Mono");
        }
        let other = db(&[("Noto Color Emoji", upright), ("Hack", upright)]);
        assert_eq!(upright_monospace(&other, "Not Installed").unwrap(), "Hack");
        assert_eq!(upright_monospace(&db(&[]), "Hack"), None);
    }

    #[test]
    fn sprites_and_glyphs_share_the_atlas_and_are_rasterized_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static DRAWN: AtomicUsize = AtomicUsize::new(0);
        let square = |side: u16, is_color: bool| {
            move || {
                DRAWN.fetch_add(1, Ordering::Relaxed);
                let (side, bpp) = (u32::from(side), if is_color { 4 } else { 1 });
                Raster {
                    width: side,
                    height: side,
                    left: 0,
                    top: 0,
                    is_color,
                    data: vec![0xff; (side * side * bpp) as usize],
                }
            }
        };
        let sprite = |id, size_px| SpriteKey { id, size_px };
        let (mut ts, mut atlas) = (TextSystem::default(), Atlas::default());
        let mut text = Buffer::new(&mut ts.fonts, Metrics::new(15.0, 22.0));
        text.set_text("a", &Attrs::new(), Shaping::Advanced, None);
        text.shape_until_scroll(&mut ts.fonts, false);
        let (tint, clip) = ([1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 99.0, 99.0]);
        for frame in 0..2 {
            ts.queue_sprite(3, sprite(1, 16), [5.4, 6.6], tint, clip, square(16, false));
            ts.queue_sprite(0, sprite(1, 16), [0.0, 0.0], tint, clip, square(16, false));
            ts.queue_sprite(0, sprite(1, 24), [0.0, 0.0], tint, clip, square(24, false));
            ts.queue_sprite(1, sprite(2, 16), [0.0, 0.0], tint, clip, square(16, true));
            ts.queue_layer(3, &text, 1.0, tint, clip, |_, _| (0.0, 0.0));
            let layers = ts.resolve_layers(&mut atlas);
            assert_eq!(
                layers.iter().map(Vec::len).collect::<Vec<_>>(),
                [2, 1, 0, 2]
            );
            let [icon, glyph] = layers[3][..] else {
                unreachable!()
            };
            assert_eq!((icon.pos, icon.size), ([5.0, 7.0], [16.0; 2]));
            assert_eq!((icon.fg_rgba, icon.clip_rect), (tint, clip));
            assert_eq!(icon.uv_rect, layers[0][0].uv_rect, "one key, one slot");
            assert_ne!(icon.uv_rect, glyph.uv_rect);
            assert_eq!(
                layers[0][1].size, [24.0; 2],
                "another size is another sprite"
            );
            assert_eq!((icon.is_color, layers[1][0].is_color), (0, 1));
            // Three sprites and a glyph, all of the first frame.
            assert_eq!(DRAWN.load(Ordering::Relaxed), 3);
            assert_eq!(atlas.pending_glyphs, if frame == 0 { 4 } else { 0 });
            atlas.clear_dirty();
        }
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
        ts.queue(&buf, 1.0, [1.0; 4], [0.0, 0.0, 500.0, 500.0], |_, _| {
            (0.0, 0.0)
        });
        let glyphs = ts.resolve(&mut atlas);
        assert!(
            !glyphs.is_empty(),
            "atlas should still resolve visible glyphs"
        );
        assert!(
            ts.cache.image_cache.is_empty(),
            "SwashCache::image_cache must stay empty when Atlas owns rasterized glyphs"
        );
    }
}
