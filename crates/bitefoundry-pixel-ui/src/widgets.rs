//! Widgets paint relative to a surface origin and return absolute cell hit rectangles.
use crate::surface::{cell_pixels, ui_font_px, DrawCtx, PxRect, Rgba, UiFontRole};
use bitefoundry_theme::{ThemePickerLayout, ThemePickerState};
use bitefoundry_tui_chrome::{ContextMenuState, ToastLevel};
use bitefoundry_tui_mouse::{HorizontalScrollbarGeom, ScrollbarGeom};
use cosmic_text::{Attrs, Weight};
use ratatui::layout::{Margin, Rect};
use ratatui::style::Color;
use unicode_width::UnicodeWidthStr;

type Cell = (u16, u16);

fn scale(cell: Cell) -> f32 {
    f32::from(cell.1) / 18.
}

fn inset([x, y, w, h]: PxRect, pad: f32) -> PxRect {
    [x + pad, y + pad, w - pad * 2., h - pad * 2.]
}

fn inner(mut r: Rect) -> Rect {
    if r.width > 2 {
        r.x += 1;
        r.width -= 2;
    }
    r
}

struct Painter<'a, 'b> {
    ctx: &'a mut DrawCtx<'b>,
    origin: Rect,
    cell: Cell,
    primary: f32,
    secondary: f32,
}

impl<'a, 'b> Painter<'a, 'b> {
    fn new(ctx: &'a mut DrawCtx<'b>, origin: Rect, cell: Cell) -> Self {
        // DrawCtx adjusts the baseline and clip for tail bands, including input_strip.
        let px = |role| ui_font_px(cell, role, cell.1.into()) as f32;
        Self {
            ctx,
            origin,
            cell,
            primary: px(UiFontRole::Primary),
            secondary: px(UiFontRole::Secondary),
        }
    }

    fn px(&self, r: Rect) -> PxRect {
        cell_pixels(r, self.origin, self.cell)
    }

    fn dp(&self, size: f32) -> f32 {
        size * scale(self.cell)
    }

    fn card(&mut self, r: Rect, radius: f32, bg: Rgba) {
        if r.is_empty() {
            return;
        }
        let b = inset(self.px(r), 0.5);
        let radius = self.dp(radius);
        self.ctx.surf.shadow(b, radius);
        self.ctx.surf.fill_rounded_rect(b, radius, bg);
        self.ctx
            .surf
            .stroke_rounded_rect(b, radius, 1., self.ctx.palette.popover_border);
    }

    fn fill(&mut self, r: Rect, color: Rgba) {
        self.ctx
            .surf
            .fill_rounded_rect(inset(self.px(r), 1.), self.dp(5.), color);
    }

    fn text(&mut self, r: Rect, text: &str, color: Rgba) {
        self.ctx
            .draw_text(text, self.px(r), self.primary, color, Attrs::new());
    }

    fn small(&mut self, r: Rect, text: &str, color: Rgba) {
        self.ctx
            .draw_text(text, self.px(r), self.secondary, color, Attrs::new());
    }

    fn title(&mut self, r: Rect, text: &str) {
        self.ctx.draw_text(
            text,
            self.px(r),
            self.primary,
            self.ctx.palette.ink_soft,
            Attrs::new().weight(Weight::BOLD),
        );
    }

    fn center(&mut self, r: Rect, text: &str, color: Rgba) {
        self.ctx
            .draw_text_centered(text, self.px(r), self.secondary, color, Attrs::new());
    }

    fn menu_row(
        &mut self,
        mut r: Rect,
        label: &str,
        shortcut: &str,
        enabled: bool,
        selected: bool,
    ) {
        let p = self.ctx.palette;
        if enabled && selected {
            self.fill(r, p.accent_soft);
        }
        let fg = if !enabled {
            p.subtle
        } else if selected {
            p.accent
        } else {
            p.ink
        };
        if !shortcut.is_empty() {
            let w = (shortcut.width() + 1).min(usize::from(r.width / 2)) as u16;
            let hint = Rect::new(r.right() - w, r.y, w, r.height);
            r.width -= w;
            self.fill(hint, p.chrome_bar);
            self.center(hint, shortcut, if enabled { p.muted } else { p.subtle });
        }
        self.text(r, label, fg);
    }
}

pub struct ContextMenuPaintResult {
    pub rect: Rect,
    /// Only actionable rows, indexed into ContextMenuState::items.
    pub item_hits: Vec<(Rect, usize)>,
}

/// Pixel view of the app's keyboard and selection state.
pub struct ContextMenu<'a> {
    pub menu: &'a ContextMenuState,
}

impl ContextMenu<'_> {
    pub fn render(
        &self,
        ctx: &mut DrawCtx<'_>,
        origin: Rect,
        cell: Cell,
        area: Rect,
    ) -> ContextMenuPaintResult {
        let menu = self.menu;
        let rect = menu.popup_rect(area);
        let p = ctx.palette;
        let mut painter = Painter::new(ctx, origin, cell);
        painter.card(rect, 10., p.popover_bg);
        painter.title(
            inner(Rect {
                height: rect.height.min(1),
                ..rect
            }),
            &menu.title,
        );
        // Chrome leaves gaps for separators, but supplies disabled rows for painting.
        let mut item_hits = menu.item_hit_rects(area);
        let mut rows = item_hits.iter().peekable();
        if rect.width >= 4 && !menu.items.is_empty() {
            for y in rect.y.saturating_add(1)..rect.bottom().saturating_sub(1) {
                if let Some(&(r, i)) = rows.next_if(|(r, _)| r.y == y) {
                    let item = &menu.items[i];
                    painter.menu_row(
                        r,
                        &item.label,
                        item.shortcut.as_deref().unwrap_or_default(),
                        item.enabled,
                        i == menu.selected,
                    );
                } else {
                    let [x, y, w, h] = painter.px(inner(Rect::new(rect.x, y, rect.width, 1)));
                    painter
                        .ctx
                        .surf
                        .fill_rect([x, y + h / 2., w, 1.], p.hairline);
                }
            }
        }
        item_hits.retain(|&(_, i)| menu.items[i].enabled);
        ContextMenuPaintResult { rect, item_hits }
    }
}

/// The application owns notification timing and the queue.
pub struct Toast<'a> {
    pub message: &'a str,
    pub level: ToastLevel,
}

impl Toast<'_> {
    /// Center above the bottom edge of the anchor area.
    pub fn rect(&self, area: Rect) -> Rect {
        let width = (self.message.width() + 4).min(usize::from(area.width)) as u16;
        let height = area.height.min(if area.height < 18 { 1 } else { 2 });
        Rect::new(
            area.x + (area.width - width) / 2,
            area.bottom().saturating_sub(height + 1).max(area.y),
            width,
            height,
        )
    }

    pub fn render(&self, ctx: &mut DrawCtx<'_>, origin: Rect, cell: Cell, area: Rect) -> Rect {
        let r = self.rect(area);
        let p = ctx.palette;
        let mut painter = Painter::new(ctx, origin, cell);
        painter.card(r, 18., p.ink);
        painter.center(inner(r), self.message, p.chrome_bg);
        let dot = match self.level {
            ToastLevel::Info => return r,
            ToastLevel::Success => p.saved_dot,
            ToastLevel::Warning => p.dirty_dot,
            ToastLevel::Error => [239, 68, 68, 255],
        };
        if r.width > 2 {
            let [x, y, _, h] = painter.px(r);
            let cw = f32::from(cell.0);
            painter
                .ctx
                .surf
                .fill_circle(x + cw * 0.75, y + h / 2., cw * 0.25, dot);
        }
        r
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrollbarAxisState {
    pub hovered: bool,
    pub dragging: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollbarHits {
    pub thumb: Rect,
    pub track: Rect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OverlayScrollbarHits {
    pub vertical: Option<ScrollbarHits>,
    pub horizontal: Option<ScrollbarHits>,
}

#[derive(Default)]
pub struct OverlayScrollbars<'a> {
    pub vertical: Option<&'a ScrollbarGeom>,
    pub horizontal: Option<&'a HorizontalScrollbarGeom>,
    pub vertical_state: ScrollbarAxisState,
    pub horizontal_state: ScrollbarAxisState,
}

impl OverlayScrollbars<'_> {
    /// Clip thumbs to the region's safe pixel height for Sixel output.
    pub fn render(
        &self,
        ctx: &mut DrawCtx<'_>,
        origin: Rect,
        cell: Cell,
        safe_height: u32,
    ) -> OverlayScrollbarHits {
        let s = scale(cell);
        let p = ctx.palette;
        let bottom = safe_height as f32;
        let color = |axis: ScrollbarAxisState| {
            if axis.hovered || axis.dragging {
                p.scroll_thumb_hover
            } else {
                p.scroll_thumb
            }
        };
        let mut hits = OverlayScrollbarHits::default();
        if let Some(geom) = self.vertical.filter(|g| g.is_scrollable()) {
            let thumb = geom.thumb_rect();
            let [x, y, w, h] = cell_pixels(thumb, origin, cell);
            let gutter = (8. * s).min(w);
            let end = (y + h).min(bottom);
            ctx.surf.fill_rounded_rect(
                [x + w - gutter * 0.75, y, gutter * 0.5, end - y],
                gutter * 0.25,
                color(self.vertical_state),
            );
            hits.vertical = Some(ScrollbarHits {
                thumb,
                track: geom.track,
            });
        }
        if let Some(geom) = self.horizontal.filter(|g| g.is_scrollable()) {
            let thumb = geom.thumb_rect();
            let [x, y, w, h] = cell_pixels(thumb, origin, cell);
            let end = (y + h).min(bottom);
            let gutter = (8. * s).min(end - y);
            ctx.surf.fill_rounded_rect(
                [x, end - gutter * 0.75, w, gutter * 0.5],
                gutter * 0.25,
                color(self.horizontal_state),
            );
            hits.horizontal = Some(ScrollbarHits {
                thumb,
                track: geom.track,
            });
        }
        hits
    }
}

/// Caller-translated strings for [`paint_theme_picker_pixel`].
#[derive(Debug, Clone, Copy)]
pub struct ThemePickerLabels<'a> {
    pub title: &'a str,
    /// Shown while the filter is inactive and empty.
    pub filter_placeholder: &'a str,
    pub footer: &'a str,
    pub light_tag: &'a str,
    pub dark_tag: &'a str,
}

/// The backdrop dimming behind the theme picker card.
pub const THEME_PICKER_SCRIM: Rgba = [0, 0, 0, 140];

/// The theme picker card centred in `area`, in absolute cells.
pub fn theme_picker_card_rect(area: Rect, filtered_len: usize) -> Rect {
    let list = filtered_len.clamp(1, 14) as u16;
    let (w, h) = (
        area.width.saturating_sub(4).min(60),
        (list + 5).min(area.height.saturating_sub(2)),
    );
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// `card` grown by the widest card shadow (6 px across, 2 px above and 10 px
/// below), in whole cells and clipped to `area`.
pub fn shadow_pad_rect(card: Rect, area: Rect, cell: Cell) -> Rect {
    if card.is_empty() {
        return Rect::ZERO;
    }
    let (cw, ch) = cell;
    let pad_x = 6u16.div_ceil(cw.max(1));
    let (top, bottom) = (2u16.div_ceil(ch.max(1)), 10u16.div_ceil(ch.max(1)));
    let (x, y) = (card.x.saturating_sub(pad_x), card.y.saturating_sub(top));
    let grown = Rect {
        x,
        y,
        width: card.right().saturating_add(pad_x) - x,
        height: card.bottom().saturating_add(bottom) - y,
    };
    grown.intersection(area)
}

/// Dims `area` and paints the theme picker card on a surface rooted at `area`,
/// as from `PixelCompositor::composite_overlay`. The layout and the filter caret,
/// returned while the filter is being typed, are absolute cells.
pub fn paint_theme_picker_pixel(
    ctx: &mut DrawCtx<'_>,
    area: Rect,
    cell: Cell,
    picker: &ThemePickerState,
    hover_filtered: Option<usize>,
    labels: &ThemePickerLabels<'_>,
) -> (ThemePickerLayout, Option<(u16, u16)>) {
    if area.is_empty() || cell.0 == 0 || cell.1 == 0 {
        return (ThemePickerLayout::default(), None);
    }
    ctx.surf
        .fill_rect(cell_pixels(area, area, cell), THEME_PICKER_SCRIM);
    paint_theme_picker_card_pixel(ctx, area, area, cell, picker, hover_filtered, labels)
}

/// Paints only the theme picker card centred in `area` on a surface rooted at
/// `origin`, such as its [`shadow_pad_rect`] under
/// `PixelCompositor::composite_overlay_scrim`. Returns what
/// [`paint_theme_picker_pixel`] does.
pub fn paint_theme_picker_card_pixel(
    ctx: &mut DrawCtx<'_>,
    origin: Rect,
    area: Rect,
    cell: Cell,
    picker: &ThemePickerState,
    hover_filtered: Option<usize>,
    labels: &ThemePickerLabels<'_>,
) -> (ThemePickerLayout, Option<(u16, u16)>) {
    let mut layout = ThemePickerLayout::default();
    if area.is_empty() || cell.0 == 0 || cell.1 == 0 {
        return (layout, None);
    }
    let p = ctx.palette;
    let card = theme_picker_card_rect(area, picker.filtered.len());
    layout.modal_area = card;
    if card.is_empty() {
        return (layout, None);
    }
    let mut painter = Painter::new(ctx, origin, cell);
    painter.card(card, 10., p.surface_elevated);
    let mut body = card.inner(Margin::new(2, 1));
    painter.text(take_top(&mut body), labels.title, p.ink);
    let filter_row = take_top(&mut body);
    painter.small(take_bottom(&mut body), labels.footer, p.muted);

    // Keep the end of a long query, where the caret is, inside the row.
    let room = f32::from(filter_row.width) * f32::from(cell.0);
    let px = painter.secondary;
    let mut tail = picker.query.as_str();
    if picker.filter_active {
        let starts: Vec<usize> = tail.char_indices().map(|(i, _)| i).collect();
        let k = starts.partition_point(|&i| {
            let text = format!("/ {}", &tail[i..]);
            painter.ctx.measure_text(&text, px, Attrs::new()) > room
        });
        tail = &tail[starts.get(k).copied().unwrap_or(tail.len())..];
    }
    let filter = format!("/ {tail}");
    let shown = match (picker.filter_active, picker.query.is_empty()) {
        (false, true) => labels.filter_placeholder,
        _ => &filter,
    };
    painter.small(filter_row, shown, p.ink_soft);
    let cursor = (picker.filter_active && !filter_row.is_empty()).then(|| {
        let text_w = painter.ctx.measure_text(&filter, px, Attrs::new());
        let col = (text_w / f32::from(cell.0)).ceil() as u16;
        let x = filter_row.x.saturating_add(col);
        (x.min(filter_row.right() - 1), filter_row.y)
    });
    layout.filter_area = filter_row;
    layout.list_area = body;
    if picker.filtered.is_empty() {
        if let Some(row) = body.rows().next() {
            if !row.is_empty() {
                painter.small(row, "No matching themes", p.muted);
            }
        }
    }

    let n = usize::from(body.height).max(1);
    let sel = picker.selected;
    let top = if sel >= picker.scroll + n {
        sel + 1 - n
    } else {
        picker.scroll.min(sel)
    };
    for (row, (i, &entry)) in body
        .rows()
        .zip(picker.filtered.iter().enumerate().skip(top))
    {
        if row.is_empty() {
            break;
        }
        let Some(e) = picker.entries.get(entry) else {
            continue;
        };
        layout.row_rects.push((i, row));
        let fill = match (i == sel, hover_filtered == Some(i)) {
            (true, _) => Some(p.accent_soft),
            (false, true) => Some(p.btn_hover),
            _ => None,
        };
        if let Some(fill) = fill {
            let r = painter.px(row);
            painter.ctx.surf.fill_rounded_rect(r, 4., fill);
        }
        let mut label = row;
        let swatches = take_right(&mut label, 7);
        let tag = take_right(&mut label, 7);
        let name = match e.id == picker.active_id {
            true => format!("{} ✓", e.label),
            false => e.label.clone(),
        };
        painter.text(label, &name, if i == sel { p.accent } else { p.ink });
        let light = if e.is_light {
            labels.light_tag
        } else {
            labels.dark_tag
        };
        painter.small(tag, light, p.ink_soft);
        let [sx, sy, sw, sh] = painter.px(swatches);
        let r = (sh * 0.28).min(sw / 7.);
        let t = &e.tokens;
        // Editorial themes keep the canvas transparent; show their surface instead.
        let bg = if t.bg_canvas == Color::Reset {
            t.sidebar_surface_bg()
        } else {
            t.bg_canvas
        };
        for (k, color) in [bg, t.fg_primary, t.accent].into_iter().enumerate() {
            if let Color::Rgb(red, green, blue) = color {
                let (cx, cy) = (sx + sw * (0.2 + 0.3 * k as f32), sy + sh / 2.);
                let surf = &mut *painter.ctx.surf;
                surf.fill_circle(cx, cy, r + 1., p.popover_border);
                surf.fill_circle(cx, cy, r, [red, green, blue, 255]);
            }
        }
    }
    (layout, cursor)
}

/// The first row of area, taken off its top.
fn take_top(area: &mut Rect) -> Rect {
    let row = Rect {
        height: area.height.min(1),
        ..*area
    };
    area.y += row.height;
    area.height -= row.height;
    row
}

/// The last row of area, taken off its bottom.
fn take_bottom(area: &mut Rect) -> Rect {
    let height = area.height.min(1);
    area.height -= height;
    Rect {
        y: area.bottom(),
        height,
        ..*area
    }
}

/// Up to width columns off the right of row.
fn take_right(row: &mut Rect, width: u16) -> Rect {
    let width = width.min(row.width);
    row.width -= width;
    Rect {
        x: row.right(),
        width,
        ..*row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PixelSurface, StudioPalette};
    use bitefoundry_theme::{builtin_entries, ThemeCatalog};
    use bitefoundry_tui_chrome::ContextMenuItem;
    use cosmic_text::{FontSystem, SwashCache};

    const AREA: Rect = Rect::new(4, 3, 20, 5);
    const CELL: Cell = (10, 20);
    const WHITE: Rgba = [255; 4];

    fn paint<T>(draw: impl FnOnce(&mut DrawCtx<'_>) -> T) -> (T, Vec<Rgba>) {
        paint_sized(200, 100, draw)
    }

    fn paint_sized<T>(w: u32, h: u32, draw: impl FnOnce(&mut DrawCtx<'_>) -> T) -> (T, Vec<Rgba>) {
        let mut pixels = vec![WHITE; (w * h) as usize];
        let result = draw(&mut DrawCtx {
            surf: &mut PixelSurface::new(pixels.as_flattened_mut(), w, h),
            palette: &StudioPalette::LIGHT,
            fonts: &mut FontSystem::new(),
            swash: &mut SwashCache::new(),
        });
        (result, pixels)
    }

    #[test]
    fn disabled_menu_label_is_dim_but_only_enabled_rows_are_hits() {
        let menu = ContextMenuState::new(
            "Edit",
            (4, 3),
            vec![
                ContextMenuItem::new("Copy", Some("Ctrl+C")),
                ContextMenuItem::separator(),
                ContextMenuItem::new("Paste", None).with_enabled(false),
            ],
        );
        let (result, pixels) =
            paint(|ctx| ContextMenu { menu: &menu }.render(ctx, AREA, CELL, AREA));
        assert_eq!(result.rect, AREA);
        assert_eq!(result.item_hits, [(Rect::new(5, 4, 18, 1), 0)]);
        let rows = pixels.as_chunks::<200>().0;
        let dim = rows[60..80]
            .iter()
            .flat_map(|r| &r[10..80])
            .map(|p| p[0])
            .min()
            .unwrap();
        assert!((StudioPalette::LIGHT.subtle[0]..220).contains(&dim));
        assert_eq!(rows[50][100], StudioPalette::LIGHT.hairline);
    }

    #[test]
    fn scrollbar_paint_and_hits_require_scrollable_geometry() {
        let v = Rect::new(23, 3, 1, 5);
        let h = Rect::new(4, 7, 20, 1);
        for len in [5, 50] {
            let vertical = ScrollbarGeom::new(v, len, 5, 0);
            let horizontal = HorizontalScrollbarGeom::new(h, len, 5, 0);
            let bars = OverlayScrollbars {
                vertical: Some(&vertical),
                horizontal: Some(&horizontal),
                vertical_state: ScrollbarAxisState {
                    hovered: true,
                    dragging: false,
                },
                horizontal_state: ScrollbarAxisState {
                    hovered: false,
                    dragging: true,
                },
            };
            let (hits, pixels) = paint(|ctx| bars.render(ctx, AREA, CELL, 96));
            if len == 5 {
                assert_eq!(hits, OverlayScrollbarHits::default());
                assert!(pixels.iter().all(|p| *p == WHITE));
            } else {
                assert_eq!(
                    hits.vertical.unwrap(),
                    ScrollbarHits {
                        thumb: vertical.thumb_rect(),
                        track: v
                    }
                );
                assert_eq!(
                    hits.horizontal.unwrap(),
                    ScrollbarHits {
                        thumb: horizontal.thumb_rect(),
                        track: h
                    }
                );
                let rows = pixels.as_chunks::<200>().0;
                assert!(rows[10][190..].iter().any(|p| *p != WHITE));
                assert!(rows[92][..20].iter().any(|p| *p != WHITE));
                assert!(pixels[96 * 200..].iter().all(|p| *p == WHITE));
            }
        }
    }

    #[test]
    fn centered_text_matches_measuring_then_drawing() {
        let ink = StudioPalette::LIGHT.ink;
        let rect = [20., 30., 60., 20.];
        for text in ["Ctrl+C", "Ctrl+Shift+Alt+Delete"] {
            let (fits, old) = paint(|ctx| {
                let [x, y, w, h] = rect;
                let line_w = ctx.measure_text(text, 14., Attrs::new());
                let dx = ((w - line_w) / 2.).max(0.);
                ctx.draw_text(text, [x + dx, y, w - dx, h], 14., ink, Attrs::new());
                line_w <= w
            });
            let ((), new) = paint(|ctx| ctx.draw_text_centered(text, rect, 14., ink, Attrs::new()));
            assert_eq!(fits, text == "Ctrl+C");
            assert!(new.iter().any(|p| *p != WHITE));
            assert!(old == new, "{text}");
        }
    }

    #[test]
    fn toast_uses_display_width_and_anchor() {
        let toast = Toast {
            message: "저장",
            level: ToastLevel::Success,
        };
        let (rect, pixels) = paint(|ctx| toast.render(ctx, AREA, CELL, AREA));
        assert_eq!(rect, Rect::new(10, 6, 8, 1));
        assert!(pixels.contains(&StudioPalette::LIGHT.saved_dot));
        assert_eq!(toast.rect(Rect::new(3, 5, 6, 20)), Rect::new(3, 22, 6, 2));
    }

    const LABELS: ThemePickerLabels<'static> = ThemePickerLabels {
        title: "App Theme",
        filter_placeholder: "Type to filter",
        footer: "Enter apply · Esc cancel",
        light_tag: "light",
        dark_tag: "dark",
    };

    fn picker(current: &str) -> ThemePickerState {
        let catalog = ThemeCatalog {
            entries: builtin_entries(),
        };
        ThemePickerState::new(catalog, current)
    }

    fn within(inner: Rect, outer: Rect) -> bool {
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.right() <= outer.right()
            && inner.bottom() <= outer.bottom()
    }

    /// Paints on a surface rooted at area, as composite_overlay allocates it.
    fn paint_picker(
        area: Rect,
        picker: &ThemePickerState,
        hover: Option<usize>,
    ) -> (ThemePickerLayout, Option<(u16, u16)>, Vec<Rgba>) {
        let (w, h) = (area.width.max(1) * CELL.0, area.height.max(1) * CELL.1);
        let ((layout, cursor), pixels) = paint_sized(w.into(), h.into(), |ctx| {
            paint_theme_picker_pixel(ctx, area, CELL, picker, hover, &LABELS)
        });
        (layout, cursor, pixels)
    }

    fn pixel(pixels: &[Rgba], area: Rect, x: f32, y: f32) -> Rgba {
        pixels[y as usize * usize::from(area.width * CELL.0) + x as usize]
    }

    #[test]
    fn theme_picker_tiny_areas_keep_rows_and_cursor_inside() {
        let mut state = picker("midnight-dark");
        state.query = "dark".into();
        state.filter_active = true;
        let (layout, cursor, _) = paint_picker(Rect::ZERO, &state, None);
        assert_eq!((layout, cursor), (ThemePickerLayout::default(), None));
        for area in [
            Rect::new(0, 0, 5, 4),
            Rect::new(0, 0, 10, 5),
            Rect::new(3, 2, 8, 20),
        ] {
            let (layout, cursor, _) = paint_picker(area, &state, Some(0));
            assert!(within(layout.modal_area, area), "{area:?}");
            for &(_, row) in &layout.row_rects {
                assert!(!row.is_empty() && within(row, layout.list_area), "{area:?}");
                assert!(within(row, area), "{area:?}");
            }
            if let Some((x, y)) = cursor {
                assert!(layout.is_in_filter(x, y), "{area:?}");
            }
        }
    }

    #[test]
    fn theme_picker_dims_area_and_returns_rows_and_cursor_in_cells() {
        let area = Rect::new(2, 1, 80, 24);
        let mut state = picker("midnight-dark");
        state.filter_active = true;
        let hover = (0..state.filtered.len()).find(|&i| i != state.selected);
        let (layout, cursor, pixels) = paint_picker(area, &state, hover);

        assert!(!layout.modal_area.is_empty() && within(layout.modal_area, area));
        assert_eq!(layout.row_rects.len(), 14);
        for (k, &(i, row)) in layout.row_rects.iter().enumerate() {
            assert_eq!(i, k);
            assert!(within(row, layout.list_area) && within(row, area));
        }
        let (x, y) = cursor.unwrap();
        assert!(layout.is_in_filter(x, y));
        assert!(pixels[0][0] < 140, "backdrop is dimmed");

        // Past the label and before the tag, a row shows only its fill.
        let fill = |i: usize| {
            let row = layout.row_rects[i].1;
            let [x, y, _, h] = cell_pixels(Rect::new(row.x + 35, row.y, 1, 1), area, CELL);
            pixel(&pixels, area, x, y + h / 2.)
        };
        let plain = (0..14).find(|&i| i != state.selected && Some(i) != hover);
        let [sel, hov, plain] = [Some(state.selected), hover, plain].map(|i| fill(i.unwrap()));
        assert!(sel != hov && hov != plain && sel != plain);
    }

    #[test]
    fn theme_picker_editorial_swatch_uses_sidebar_surface() {
        let area = Rect::new(2, 1, 80, 24);
        let mut state = picker("editorial-dark");
        let _ = state.handle_paste("editorial");
        let (layout, _, pixels) = paint_picker(area, &state, None);
        assert_eq!(layout.row_rects.len(), 2);
        for &(i, row) in &layout.row_rects {
            let t = &state.entries[state.filtered[i]].tokens;
            assert_eq!(t.bg_canvas, Color::Reset);
            let Color::Rgb(r, g, b) = t.sidebar_surface_bg() else {
                panic!("editorial surface is RGB");
            };
            let swatches = Rect::new(row.right() - 7, row.y, 7, 1);
            let [x, y, w, h] = cell_pixels(swatches, area, CELL);
            assert_eq!(
                pixel(&pixels, area, x + w * 0.2, y + h / 2.),
                [r, g, b, 255]
            );
        }
    }

    #[test]
    fn shadow_pad_covers_the_card_shadow_in_whole_cells() {
        let (card, area) = (Rect::new(10, 10, 5, 3), Rect::new(0, 0, 100, 100));
        for (cell, want) in [
            ((0, 0), Rect::new(4, 8, 17, 15)),
            ((1, 1), Rect::new(4, 8, 17, 15)),
            ((4, 8), Rect::new(8, 9, 9, 6)),
            ((10, 20), Rect::new(9, 9, 7, 5)),
        ] {
            assert_eq!(shadow_pad_rect(card, area, cell), want, "{cell:?}");
        }
        let edge = Rect::new(1, 0, 5, 3);
        let small = Rect::new(0, 0, 8, 4);
        assert_eq!(shadow_pad_rect(edge, small, (1, 1)), small);
        let max = u16::MAX;
        let (corner, far) = (
            Rect::new(max - 3, max - 2, 3, 2),
            Rect::new(max - 10, max - 10, 10, 10),
        );
        let clipped = shadow_pad_rect(corner, far, CELL);
        assert_eq!(
            (clipped.x, clipped.y, clipped.right(), clipped.bottom()),
            (max - 4, max - 3, max, max)
        );
        assert_eq!(
            shadow_pad_rect(Rect::new(5, 5, 0, 3), area, CELL),
            Rect::ZERO
        );
    }

    #[test]
    fn theme_picker_card_paints_the_same_pixels_inside_its_shadow_pad() {
        let area = Rect::new(2, 1, 80, 24);
        let mut state = picker("midnight-dark");
        state.filter_active = true;
        let (full_layout, full_cursor, full) = paint_picker(area, &state, Some(1));
        let card = theme_picker_card_rect(area, state.filtered.len());
        assert_eq!(full_layout.modal_area, card);
        let pad = shadow_pad_rect(card, area, CELL);
        assert!(within(card, pad) && pad != card && within(pad, area));
        let [x0, y0, w, h] = cell_pixels(pad, area, CELL);
        let ((layout, cursor), pixels) = paint_sized(w as u32, h as u32, |ctx| {
            ctx.surf.fill_rect([0., 0., w, h], THEME_PICKER_SCRIM);
            paint_theme_picker_card_pixel(ctx, pad, area, CELL, &state, Some(1), &LABELS)
        });
        assert_eq!((layout, cursor), (full_layout, full_cursor));
        // Outside the pad the full paint shows only the scrim.
        let [.., fw, fh] = cell_pixels(area, area, CELL);
        for y in 0..fh as u16 {
            for x in 0..fw as u16 {
                let (x, y) = (f32::from(x), f32::from(y));
                let inside = (x0..x0 + w).contains(&x) && (y0..y0 + h).contains(&y);
                let want = match inside {
                    true => pixel(&pixels, pad, x - x0, y - y0),
                    false => full[0],
                };
                assert_eq!(pixel(&full, area, x, y), want, "({x}, {y})");
            }
        }
    }

    #[test]
    fn theme_picker_shows_a_muted_hint_when_nothing_matches() {
        let mut state = picker("midnight-dark");
        let _ = state.handle_paste("no-such-theme");
        assert!(state.filtered.is_empty());
        let area = Rect::new(2, 1, 80, 24);
        let (layout, _, pixels) = paint_picker(area, &state, None);
        assert!(layout.row_rects.is_empty());
        let row = layout.list_area.rows().next().unwrap();
        let [x, y, w, h] = cell_pixels(row, area, CELL);
        let darkest = (y as u16..(y + h) as u16)
            .flat_map(|py| (x as u16..(x + w) as u16).map(move |px| (px, py)))
            .map(|(px, py)| pixel(&pixels, area, px.into(), py.into())[0])
            .min()
            .unwrap();
        let p = StudioPalette::LIGHT;
        assert!((p.muted[0]..p.surface_elevated[0]).contains(&darkest));

        // A list with no row, or a zero-width row, skips the hint.
        for area in [Rect::new(0, 0, 20, 6), Rect::new(0, 0, 8, 12)] {
            let (layout, _, _) = paint_picker(area, &state, None);
            let first = layout.list_area.rows().next();
            assert!(first.is_none_or(|row| row.is_empty()), "{area:?}");
            assert!(within(layout.modal_area, area), "{area:?}");
        }
    }

    #[test]
    fn theme_picker_long_filter_keeps_cursor_in_filter_row() {
        let mut state = picker("midnight-dark");
        state.query = "테마 filter ".repeat(40);
        state.filter_active = true;
        for area in [Rect::new(2, 1, 80, 24), Rect::new(0, 0, 20, 12)] {
            let (layout, cursor, _) = paint_picker(area, &state, None);
            let (x, y) = cursor.unwrap();
            assert!(layout.is_in_filter(x, y), "{area:?}");
            assert!(within(layout.filter_area, area), "{area:?}");
        }
    }
}
