//! Widgets paint relative to a surface origin and return absolute cell hit rectangles.
use crate::surface::{cell_pixels, ui_font_px, DrawCtx, PxRect, Rgba, UiFontRole};
use bitefoundry_tui_chrome::{ContextMenuState, ToastLevel};
use bitefoundry_tui_mouse::{HorizontalScrollbarGeom, ScrollbarGeom};
use cosmic_text::{Attrs, Weight};
use ratatui::layout::Rect;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PixelSurface, StudioPalette};
    use bitefoundry_tui_chrome::ContextMenuItem;
    use cosmic_text::{FontSystem, SwashCache};

    const AREA: Rect = Rect::new(4, 3, 20, 5);
    const CELL: Cell = (10, 20);
    const WHITE: Rgba = [255; 4];

    fn paint<T>(draw: impl FnOnce(&mut DrawCtx<'_>) -> T) -> (T, Vec<Rgba>) {
        let mut pixels = vec![WHITE; 200 * 100];
        let result = draw(&mut DrawCtx {
            surf: &mut PixelSurface::new(pixels.as_flattened_mut(), 200, 100),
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
}
