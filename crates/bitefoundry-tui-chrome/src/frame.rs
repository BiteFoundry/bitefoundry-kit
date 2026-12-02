//! Shared Ratatui editorial frame, section header, pane divider, and responsive keycap hint bar.

use bitefoundry_theme::SemanticStyles;
use bitefoundry_tui_mouse::HitMap;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;
use unicode_width::UnicodeWidthStr;

use crate::text::truncate_width_ascii;

/// Single-line borders for terminals limited to ASCII glyphs.
pub const ASCII_BORDER_SET: border::Set<'static> = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

pub(crate) fn draw_frame_border(buf: &mut Buffer, area: Rect, style: Style, ascii: bool) {
    let border = if ascii {
        ASCII_BORDER_SET
    } else {
        border::ROUNDED
    };
    let (x0, y0) = (area.x, area.y);
    let (x1, y1) = (area.right() - 1, area.bottom() - 1);
    let mut paint = |x, y, symbol: &str| {
        buf[(x, y)].set_symbol(symbol).set_style(style);
    };
    paint(x0, y0, border.top_left);
    paint(x1, y0, border.top_right);
    paint(x0, y1, border.bottom_left);
    paint(x1, y1, border.bottom_right);
    for x in (x0 + 1)..x1 {
        paint(x, y0, border.horizontal_top);
        paint(x, y1, border.horizontal_bottom);
    }
    for y in (y0 + 1)..y1 {
        paint(x0, y, border.vertical_left);
        paint(x1, y, border.vertical_right);
    }
}

/// Semantic style bundle for [`draw_rounded_frame`], [`render_section_header`], and
/// [`paint_vertical_divider`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameStyles {
    /// Use ASCII for chrome glyphs and truncation markers.
    pub ascii: bool,
    pub rule: Style,
    pub rule_focused: Style,
    pub title: Style,
    pub body: Style,
    pub muted: Style,
    pub keycap: Style,
    pub accent: Style,
    pub active_pill: Style,
    pub hover_pill: Style,
    pub hover: Style,
    pub selected: Style,
}

impl FrameStyles {
    /// Derives a zero-`Modifier::DIM` [`FrameStyles`] table from [`SemanticStyles`].
    #[must_use]
    pub fn from_semantic(styles: &SemanticStyles) -> Self {
        let t = styles.tokens();
        let muted = if t.no_color {
            Style::default()
        } else {
            Style::default().fg(t.fg_muted)
        };
        let hover = if t.no_color || t.ansi16_only {
            Style::default().add_modifier(Modifier::UNDERLINED)
        } else if t.bg_elevated != Color::Reset && t.bg_elevated != t.bg_canvas {
            Style::default().fg(t.fg_primary).bg(t.bg_elevated)
        } else {
            Style::default()
                .fg(t.accent)
                .add_modifier(Modifier::UNDERLINED)
        };
        Self {
            ascii: false,
            rule: styles.rule_style(false),
            rule_focused: styles.rule_style(true),
            title: styles.title(true),
            body: styles.secondary_style(),
            muted,
            keycap: styles.keycap_style(),
            accent: styles.accent_bold_style(),
            active_pill: styles.brand_pill_style(false),
            hover_pill: styles.brand_pill_style(true),
            hover,
            selected: styles.editorial_selected_style(),
        }
    }
}

/// Tab pill descriptor embedded directly into the outer frame's top border.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameTab {
    pub index: usize,
    pub label: String,
    pub active: bool,
}

/// Clickable top-right control hint embedded directly into the outer frame's top border.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameHint<B> {
    pub key: String,
    pub label: String,
    pub button: B,
    pub active: bool,
}

impl<B> FrameHint<B> {
    /// Display width of the rendered hint (`[key label]` or ` key label ` when active).
    #[must_use]
    pub fn display_width(&self) -> u16 {
        let kw = UnicodeWidthStr::width(self.key.as_str());
        let lw = UnicodeWidthStr::width(self.label.as_str());
        // `[` + key + ` ` + label + `]`
        u16::try_from(kw + lw + 3).unwrap_or(0)
    }
}

/// Top-border header content embedded inside the single outer rounded frame.
#[derive(Debug)]
pub struct FrameHeader<'a, B> {
    pub title_prefix: &'a str,
    pub mode_badge: Option<(&'a str, Style)>,
    pub tabs: &'a [FrameTab],
    pub hints: &'a [FrameHint<B>],
}

impl<B> Clone for FrameHeader<'_, B> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<B> Copy for FrameHeader<'_, B> {}

/// Draws a single outer rounded hairline frame (`╭─ ... ─╮` / `╰───╯`) with
/// border-embedded title, optional mode badge, clickable tab pills, and right-aligned
/// clickable action hints.
///
/// Registers rendered tabs via `map_tab` and hints via `map_btn` in `hitmap`, and returns
/// the inner content [`Rect`] (1-cell inset on all four sides), or [`Rect::ZERO`] if `area`
/// is smaller than `4x3`.
#[allow(clippy::too_many_arguments)]
pub fn draw_rounded_frame<B: Copy, T: Copy>(
    buf: &mut Buffer,
    area: Rect,
    header: &FrameHeader<'_, B>,
    styles: &FrameStyles,
    hover_pos: Option<Position>,
    hitmap: &mut HitMap<T>,
    map_tab: impl Fn(usize) -> T,
    map_btn: impl Fn(B) -> T,
) -> Rect {
    let area = area.intersection(buf.area);
    if area.width < 4 || area.height < 3 {
        return Rect::ZERO;
    }

    let title_prefix = header.title_prefix;
    let tabs = header.tabs;
    let hints = header.hints;

    draw_frame_border(buf, area, styles.rule, styles.ascii);
    let x0 = area.x;
    let y0 = area.y;
    let x1 = area.right() - 1;

    // Measure right-aligned clickable hints first so left title/tabs never collide with them.
    // Reserve 1 `─` and 1 `" "` before `╮`, plus `" "` between hints.
    let mut placed_hints: Vec<(&FrameHint<B>, u16, u16)> = Vec::new();
    let mut right_cursor = x1.saturating_sub(2);
    let badge_w = header.mode_badge.map_or(0u16, |(b, _)| {
        u16::try_from(UnicodeWidthStr::width(b)).unwrap_or(0) + 1
    });
    let tabs_w = if tabs.len() > 1 {
        tabs.iter()
            .map(|tab| UnicodeWidthStr::width(tab.label.as_str()).min(24) + 3)
            .sum()
    } else {
        0
    };
    let title_min = u16::try_from(UnicodeWidthStr::width(title_prefix))
        .unwrap_or(10)
        .min(18)
        .saturating_add(badge_w);
    let min_left_reserve = x0
        .saturating_add(5)
        .saturating_add(title_min)
        .saturating_add(u16::try_from(tabs_w).unwrap_or(u16::MAX))
        .min(x1);
    for hint in hints.iter().rev() {
        let w = hint.display_width();
        if w == 0 {
            continue;
        }
        let needed = w.saturating_add(1);
        if right_cursor <= min_left_reserve.saturating_add(needed) {
            break;
        }
        let start_x = right_cursor.saturating_sub(w);
        placed_hints.push((hint, start_x, w));
        right_cursor = start_x.saturating_sub(1);
    }

    if !placed_hints.is_empty() {
        let right_pad_x = x1.saturating_sub(2);
        if right_pad_x > x0 {
            buf[(right_pad_x, y0)]
                .set_symbol(" ")
                .set_style(Style::default());
        }
        for (hint, hx, hw) in placed_hints {
            let rect = Rect::new(hx, y0, hw, 1);
            let hovered = hover_pos.is_some_and(|p| rect.contains(p));
            if hovered {
                let full = format!("[{} {}]", hint.key, hint.label);
                buf.set_stringn(hx, y0, &full, usize::from(hw), styles.hover_pill);
            } else if hint.active {
                let full = format!(" {} {} ", hint.key, hint.label);
                buf.set_stringn(hx, y0, &full, usize::from(hw), styles.active_pill);
            } else {
                let kw = u16::try_from(UnicodeWidthStr::width(hint.key.as_str())).unwrap_or(0);
                let lw = u16::try_from(UnicodeWidthStr::width(hint.label.as_str())).unwrap_or(0);
                buf.set_stringn(hx, y0, "[", 1, styles.rule);
                buf.set_stringn(
                    hx.saturating_add(1),
                    y0,
                    &hint.key,
                    usize::from(kw),
                    styles.keycap,
                );
                buf.set_stringn(
                    hx.saturating_add(1).saturating_add(kw),
                    y0,
                    " ",
                    1,
                    Style::default(),
                );
                buf.set_stringn(
                    hx.saturating_add(2).saturating_add(kw),
                    y0,
                    &hint.label,
                    usize::from(lw),
                    styles.body,
                );
                buf.set_stringn(
                    hx.saturating_add(2).saturating_add(kw).saturating_add(lw),
                    y0,
                    "]",
                    1,
                    styles.rule,
                );
            }
            hitmap.push(rect, map_btn(hint.button));
            if hx > x0 + 1 {
                buf[(hx.saturating_sub(1), y0)]
                    .set_symbol(" ")
                    .set_style(Style::default());
            }
        }
    }

    // Left-aligned title + mode badge + optional embedded tab pills.
    let left_limit = right_cursor;
    let mut cx = x0.saturating_add(3);
    if cx < left_limit {
        buf[(x0.saturating_add(2), y0)]
            .set_symbol(" ")
            .set_style(Style::default());
        let max_title = usize::from(left_limit.saturating_sub(cx));
        let title_budget = if tabs.len() > 1 {
            let reserve = (max_title / 2).min(36).max(tabs_w + usize::from(badge_w));
            max_title.saturating_sub(reserve).max(8)
        } else {
            max_title
        };
        let rendered_title = truncate_width_ascii(title_prefix, title_budget, styles.ascii);
        let tw = u16::try_from(UnicodeWidthStr::width(rendered_title.as_str())).unwrap_or(0);
        buf.set_stringn(cx, y0, &rendered_title, usize::from(tw), styles.title);
        cx = cx.saturating_add(tw);

        if let Some((badge, badge_style)) = header.mode_badge {
            let bw = u16::try_from(UnicodeWidthStr::width(badge)).unwrap_or(0);
            if bw > 0 && cx.saturating_add(1).saturating_add(bw) < left_limit {
                buf[(cx, y0)].set_symbol(" ").set_style(Style::default());
                cx = cx.saturating_add(1);
                buf.set_stringn(cx, y0, badge, usize::from(bw), badge_style);
                cx = cx.saturating_add(bw);
            }
        }
    }

    if tabs.len() > 1 {
        let separator = if styles.ascii { " | " } else { " · " };
        for tab in tabs {
            if cx.saturating_add(4) >= left_limit {
                break;
            }
            buf.set_stringn(cx, y0, separator, 3, styles.muted);
            cx = cx.saturating_add(3);

            let avail = usize::from(left_limit.saturating_sub(cx));
            if avail < 3 {
                break;
            }
            let label = truncate_width_ascii(&tab.label, avail.min(24), styles.ascii);
            let lw = u16::try_from(UnicodeWidthStr::width(label.as_str())).unwrap_or(0);
            if lw == 0 {
                break;
            }
            let rect = Rect::new(cx, y0, lw, 1);
            let hovered = hover_pos.is_some_and(|p| rect.contains(p));
            let style = if tab.active {
                styles.accent
            } else if hovered {
                styles.hover
            } else {
                styles.muted
            };
            buf.set_stringn(cx, y0, &label, usize::from(lw), style);
            hitmap.push(rect, map_tab(tab.index));
            cx = cx.saturating_add(lw);
        }
    }

    // Small breathing space after left title/tabs before top hairline resumes.
    if cx < left_limit && cx > x0 + 2 {
        buf[(cx, y0)].set_symbol(" ").set_style(Style::default());
    }

    Rect::new(x0 + 1, y0 + 1, area.width - 2, area.height - 2)
}

/// Renders a quiet hairline section header (`─ Title ────`, or `━ Title ────` when focused)
/// inside a borderless pane.
pub fn render_section_header(
    buf: &mut Buffer,
    area: Rect,
    title: &str,
    focused: bool,
    styles: &FrameStyles,
) {
    let area = area.intersection(buf.area);
    if area.width < 4 || area.height == 0 {
        return;
    }
    let y = area.y;
    let rule = if focused {
        styles.rule_focused
    } else {
        styles.rule
    };
    let label_style = if focused { styles.accent } else { styles.muted };
    let hairline = if styles.ascii { "-" } else { "─" };
    let lead_sym = match (focused, styles.ascii) {
        (true, true) => "=",
        (true, false) => "━",
        (false, _) => hairline,
    };

    buf[(area.x, y)].set_symbol(lead_sym).set_style(rule);
    buf[(area.x + 1, y)]
        .set_symbol(" ")
        .set_style(Style::default());
    let max_label = usize::from(area.width.saturating_sub(4));
    let label = truncate_width_ascii(title, max_label, styles.ascii);
    let lw = u16::try_from(UnicodeWidthStr::width(label.as_str())).unwrap_or(0);
    buf.set_stringn(area.x + 2, y, &label, usize::from(lw), label_style);

    let after = area.x.saturating_add(2).saturating_add(lw);
    if after < area.right() {
        buf[(after, y)].set_symbol(" ").set_style(Style::default());
        for x in (after + 1)..area.right() {
            buf[(x, y)].set_symbol(hairline).set_style(rule);
        }
    }
}

/// Paints a single-column vertical hairline pane divider (`│`), highlighted with
/// `styles.accent` while being dragged.
pub fn paint_vertical_divider(
    buf: &mut Buffer,
    x: u16,
    y_start: u16,
    height: u16,
    dragging: bool,
    styles: &FrameStyles,
) {
    if x < buf.area.x || x >= buf.area.right() {
        return;
    }
    let style = if dragging { styles.accent } else { styles.rule };
    let symbol = if styles.ascii { "|" } else { "│" };
    let y_end = y_start.saturating_add(height).min(buf.area.bottom());
    for y in y_start.max(buf.area.y)..y_end {
        buf[(x, y)].set_symbol(symbol).set_style(style);
    }
}

fn measure_hint_set(items: &[(&str, &str)]) -> u16 {
    let mut total = 0usize;
    for (idx, (k, lbl)) in items.iter().enumerate() {
        if idx > 0 {
            total += 3; // " · "
        }
        total += UnicodeWidthStr::width(*k);
        if !lbl.is_empty() {
            total += 1 + UnicodeWidthStr::width(*lbl);
        }
    }
    u16::try_from(total).unwrap_or(u16::MAX)
}

/// Renders the widest fitting set of right-aligned keycap-highlighted shortcut hints
/// (`key label · key label`) ending at exclusive column `right_edge_x` on row `y`.
///
/// Picks the first slice in `hint_sets` whose display width is at most `max_width`
/// (clamped to available space in `buf.area`). Returns the new left column `left_x`
/// after painting, or `right_edge_x` unchanged if no hint set fits.
#[allow(clippy::too_many_arguments)]
pub fn render_responsive_keycap_hints(
    buf: &mut Buffer,
    right_edge_x: u16,
    y: u16,
    max_width: u16,
    hint_sets: &[&[(&str, &str)]],
    keycap_style: Style,
    label_style: Style,
    rule_style: Style,
) -> u16 {
    render_responsive_keycap_hints_with_ascii(
        buf,
        right_edge_x,
        y,
        max_width,
        hint_sets,
        keycap_style,
        label_style,
        rule_style,
        false,
    )
}

/// Renders responsive keycap hints with ` | ` separators when `ascii` is enabled.
#[allow(clippy::too_many_arguments)]
pub fn render_responsive_keycap_hints_with_ascii(
    buf: &mut Buffer,
    right_edge_x: u16,
    y: u16,
    max_width: u16,
    hint_sets: &[&[(&str, &str)]],
    keycap_style: Style,
    label_style: Style,
    rule_style: Style,
    ascii: bool,
) -> u16 {
    if y < buf.area.y || y >= buf.area.bottom() || max_width == 0 {
        return right_edge_x;
    }
    let clamped_right = right_edge_x.min(buf.area.right());
    let avail = max_width.min(clamped_right.saturating_sub(buf.area.x));
    if avail == 0 {
        return right_edge_x;
    }

    let Some(chosen) = hint_sets.iter().copied().find(|items| {
        let w = measure_hint_set(items);
        w > 0 && w <= avail
    }) else {
        return right_edge_x;
    };

    let hw = measure_hint_set(chosen);
    let left_x = clamped_right.saturating_sub(hw);
    let mut hx = left_x;
    let separator = if ascii { " | " } else { " · " };
    for (idx, (k, lbl)) in chosen.iter().enumerate() {
        if idx > 0 {
            buf.set_stringn(hx, y, separator, 3, rule_style);
            hx = hx.saturating_add(3);
        }
        let kw = u16::try_from(UnicodeWidthStr::width(*k)).unwrap_or(0);
        buf.set_stringn(hx, y, k, usize::from(kw), keycap_style);
        hx = hx.saturating_add(kw);
        if !lbl.is_empty() {
            buf.set_stringn(hx, y, " ", 1, Style::default());
            hx = hx.saturating_add(1);
            let lw = u16::try_from(UnicodeWidthStr::width(*lbl)).unwrap_or(0);
            buf.set_stringn(hx, y, lbl, usize::from(lw), label_style);
            hx = hx.saturating_add(lw);
        }
    }

    left_x
}

/// Renders the widest fitting set of right-aligned keycap-highlighted shortcut hints
/// (`key label · key label`) ending at exclusive column `right_edge_x` on row `y`, and
/// registers clickable hit regions for every hint carrying `Some(button)`.
#[allow(clippy::too_many_arguments)]
pub fn render_responsive_keycap_hints_clickable<T, B, F>(
    buf: &mut Buffer,
    right_edge_x: u16,
    y: u16,
    max_width: u16,
    hint_sets: &[&[(&str, &str, Option<B>)]],
    keycap_style: Style,
    label_style: Style,
    rule_style: Style,
    ascii: bool,
    hitmap: &mut HitMap<T>,
    mut map_btn: F,
) -> u16
where
    T: Copy,
    B: Copy,
    F: FnMut(B) -> T,
{
    if y < buf.area.y || y >= buf.area.bottom() || max_width == 0 {
        return right_edge_x;
    }
    let clamped_right = right_edge_x.min(buf.area.right());
    let avail = max_width.min(clamped_right.saturating_sub(buf.area.x));
    if avail == 0 {
        return right_edge_x;
    }

    let measure = |items: &[(&str, &str, Option<B>)]| -> u16 {
        let mut total = 0usize;
        for (idx, (k, lbl, _)) in items.iter().enumerate() {
            if idx > 0 {
                total += 3;
            }
            total += UnicodeWidthStr::width(*k);
            if !lbl.is_empty() {
                total += 1 + UnicodeWidthStr::width(*lbl);
            }
        }
        u16::try_from(total).unwrap_or(u16::MAX)
    };

    let Some(chosen) = hint_sets.iter().copied().find(|items| {
        let w = measure(items);
        w > 0 && w <= avail
    }) else {
        return right_edge_x;
    };

    let hw = measure(chosen);
    let left_x = clamped_right.saturating_sub(hw);
    let mut hx = left_x;
    let separator = if ascii { " | " } else { " · " };
    for (idx, (k, lbl, btn)) in chosen.iter().enumerate() {
        if idx > 0 {
            buf.set_stringn(hx, y, separator, 3, rule_style);
            hx = hx.saturating_add(3);
        }
        let item_start = hx;
        let kw = u16::try_from(UnicodeWidthStr::width(*k)).unwrap_or(0);
        buf.set_stringn(hx, y, k, usize::from(kw), keycap_style);
        hx = hx.saturating_add(kw);
        if !lbl.is_empty() {
            buf.set_stringn(hx, y, " ", 1, Style::default());
            hx = hx.saturating_add(1);
            let lw = u16::try_from(UnicodeWidthStr::width(*lbl)).unwrap_or(0);
            buf.set_stringn(hx, y, lbl, usize::from(lw), label_style);
            hx = hx.saturating_add(lw);
        }
        if let Some(b) = btn {
            let item_w = hx.saturating_sub(item_start);
            if item_w > 0 {
                hitmap.push(Rect::new(item_start, y, item_w, 1), map_btn(*b));
            }
        }
    }

    left_x
}

#[cfg(test)]
mod tests {
    use bitefoundry_theme::{discover_themes, editorial_light, no_color, SemanticStyles};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Btn {
        Refresh,
        Quit,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Target {
        Tab(usize),
        Button(Btn),
    }

    fn row_text(buf: &Buffer, y: u16) -> String {
        (buf.area.x..buf.area.right())
            .map(|x| buf[(x, y)].symbol())
            .collect()
    }

    #[test]
    fn frame_styles_from_semantic_is_zero_dim_across_all_builtin_themes() {
        for entry in discover_themes(&[]).entries {
            let sem = SemanticStyles::from_tokens(&entry.tokens);
            let fs = FrameStyles::from_semantic(&sem);
            for style in [
                fs.rule,
                fs.rule_focused,
                fs.title,
                fs.body,
                fs.muted,
                fs.keycap,
                fs.accent,
                fs.active_pill,
                fs.hover_pill,
                fs.hover,
                fs.selected,
            ] {
                assert!(
                    !style.add_modifier.contains(Modifier::DIM),
                    "theme `{}` emitted DIM in FrameStyles: {style:?}",
                    entry.id
                );
            }
        }
        let nc = FrameStyles::from_semantic(&SemanticStyles::new(no_color()));
        assert!(!nc.muted.add_modifier.contains(Modifier::DIM));
        assert!(!nc.rule.add_modifier.contains(Modifier::DIM));
    }

    #[test]
    fn draw_rounded_frame_renders_border_tabs_hints_and_hitmap_on_test_backend() {
        let backend = TestBackend::new(80, 10);
        let mut terminal = Terminal::new(backend).unwrap();
        let styles = FrameStyles::from_semantic(&SemanticStyles::new(editorial_light()));
        let tabs = [
            FrameTab {
                index: 0,
                label: "Overview".to_string(),
                active: true,
            },
            FrameTab {
                index: 1,
                label: "Comments".to_string(),
                active: false,
            },
        ];
        let hints = [
            FrameHint {
                key: "r".to_string(),
                label: "Refresh".to_string(),
                button: Btn::Refresh,
                active: true,
            },
            FrameHint {
                key: "q".to_string(),
                label: "Quit".to_string(),
                button: Btn::Quit,
                active: false,
            },
        ];
        assert_eq!(hints[0].display_width(), 11);
        assert_eq!(hints[1].display_width(), 8);

        let header = FrameHeader {
            title_prefix: "Workspace",
            mode_badge: Some(("DEMO", styles.active_pill)),
            tabs: &tabs,
            hints: &hints,
        };
        let mut hits = HitMap::new();
        let mut inner = Rect::ZERO;

        terminal
            .draw(|f| {
                let area = f.area();
                inner = draw_rounded_frame(
                    f.buffer_mut(),
                    area,
                    &header,
                    &styles,
                    None,
                    &mut hits,
                    Target::Tab,
                    Target::Button,
                );
            })
            .unwrap();

        assert_eq!(inner, Rect::new(1, 1, 78, 8));
        let buf = terminal.backend().buffer();
        assert_eq!(buf[(0, 0)].symbol(), "╭");
        assert_eq!(buf[(79, 0)].symbol(), "╮");
        assert_eq!(buf[(0, 9)].symbol(), "╰");
        assert_eq!(buf[(79, 9)].symbol(), "╯");

        let top = row_text(buf, 0);
        assert!(top.contains("Workspace"), "top row: {top}");
        assert!(top.contains("DEMO"), "top row: {top}");
        assert!(top.contains("Overview"), "top row: {top}");
        assert!(top.contains("Comments"), "top row: {top}");
        assert!(top.contains("r Refresh"), "top row: {top}");
        assert!(top.contains("[q Quit]"), "top row: {top}");

        // Verify hitmap targets resolve cleanly.
        let tab0_rect = hits.find_rect(|t| *t == Target::Tab(0)).unwrap();
        assert_eq!(hits.hit(tab0_rect.x, tab0_rect.y), Some(Target::Tab(0)));
        let quit_rect = hits.find_rect(|t| *t == Target::Button(Btn::Quit)).unwrap();
        assert_eq!(
            hits.hit(quit_rect.x, quit_rect.y),
            Some(Target::Button(Btn::Quit))
        );
    }

    #[test]
    fn draw_rounded_frame_keeps_both_tabs_visible_at_sixty_columns() {
        let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
        let styles = FrameStyles::from_semantic(&SemanticStyles::new(editorial_light()));
        let tabs = [(0, "1 List"), (1, "2 Board")].map(|(index, label)| FrameTab {
            index,
            label: label.into(),
            active: index == 0,
        });
        let hints =
            [("r", "Refresh"), ("/", "Search"), ("q", "Quit")].map(|(key, label)| FrameHint {
                key: key.into(),
                label: label.into(),
                button: (),
                active: false,
            });
        let header = FrameHeader {
            title_prefix: "Workspace App",
            mode_badge: None,
            tabs: &tabs,
            hints: &hints,
        };

        terminal
            .draw(|frame| {
                let area = frame.area();
                draw_rounded_frame(
                    frame.buffer_mut(),
                    area,
                    &header,
                    &styles,
                    None,
                    &mut HitMap::new(),
                    Target::Tab,
                    |()| Target::Button(Btn::Quit),
                );
            })
            .unwrap();
        let top = row_text(terminal.backend().buffer(), 0);
        assert!(
            top.contains("1 List") && top.contains("2 Board"),
            "top row: {top}"
        );
        assert!(top.contains("[q Quit]"), "top row: {top}");
    }

    #[test]
    fn frame_hint_display_width_matches_cjk_and_ascii() {
        let ascii = FrameHint {
            key: "r".to_string(),
            label: "Refresh".to_string(),
            button: Btn::Refresh,
            active: false,
        };
        assert_eq!(ascii.display_width(), 11);

        let cjk = FrameHint {
            key: "q".to_string(),
            label: "종료".to_string(),
            button: Btn::Quit,
            active: false,
        };
        // '['(1) + 'q'(1) + ' '(1) + "종료"(4) + ']'(1) = 8
        assert_eq!(cjk.display_width(), 8);
    }

    #[test]
    fn section_header_divider_and_responsive_hints_paint_accurately() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 50, 6));
        let styles = FrameStyles::from_semantic(&SemanticStyles::new(editorial_light()));

        render_section_header(&mut buf, Rect::new(0, 0, 20, 1), "Outline", true, &styles);
        assert_eq!(buf[(0, 0)].symbol(), "━");
        assert!(row_text(&buf, 0).contains("Outline"));

        render_section_header(&mut buf, Rect::new(0, 1, 20, 1), "Notes", false, &styles);
        assert_eq!(buf[(0, 1)].symbol(), "─");
        assert!(row_text(&buf, 1).contains("Notes"));

        paint_vertical_divider(&mut buf, 22, 0, 4, true, &styles);
        for y in 0..4 {
            assert_eq!(buf[(22, y)].symbol(), "│");
            assert_eq!(Some(buf[(22, y)].fg), styles.accent.fg);
            assert_eq!(buf[(22, y)].modifier, styles.accent.add_modifier);
        }
        // Out-of-bounds divider is a safe no-op.
        paint_vertical_divider(&mut buf, 99, 0, 4, false, &styles);

        let hint_sets: &[&[(&str, &str)]] = &[
            &[("/", "Search"), ("Ctrl+K", "Palette"), ("q", "Quit")],
            &[("/", "Search"), ("q", "Quit")],
            &[("q", "Quit")],
        ];

        // Wide budget picks first set: "/ Search · Ctrl+K Palette · q Quit" (8 + 3 + 14 + 3 + 6 = 34)
        let left_wide = render_responsive_keycap_hints(
            &mut buf,
            49,
            5,
            40,
            hint_sets,
            styles.keycap,
            styles.muted,
            styles.rule,
        );
        assert_eq!(left_wide, 49 - 34);
        assert!(row_text(&buf, 5).contains("Ctrl+K Palette"));

        // Narrow budget falls back to second set: "/ Search · q Quit" (8 + 3 + 6 = 17)
        let left_narrow = render_responsive_keycap_hints(
            &mut buf,
            49,
            4,
            20,
            hint_sets,
            styles.keycap,
            styles.muted,
            styles.rule,
        );
        assert_eq!(left_narrow, 49 - 17);
        let row4 = row_text(&buf, 4);
        assert!(row4.contains("/ Search · q Quit"));
        assert!(!row4.contains("Palette"));

        // Budget too small for any set leaves right_edge_x unchanged.
        let left_none = render_responsive_keycap_hints(
            &mut buf,
            49,
            3,
            4,
            hint_sets,
            styles.keycap,
            styles.muted,
            styles.rule,
        );
        assert_eq!(left_none, 49);
    }

    #[test]
    fn clickable_keycap_hints_register_exact_hit_regions() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 50, 2));
        let styles = FrameStyles::from_semantic(&SemanticStyles::new(editorial_light()));
        let mut hits = HitMap::new();
        let hint_sets: &[&[(&str, &str, Option<Btn>)]] = &[&[
            ("r", "Refresh", Some(Btn::Refresh)),
            ("q", "Quit", Some(Btn::Quit)),
            ("Tab", "Focus", None),
        ]];
        // "r Refresh · q Quit · Tab Focus" = 9 + 3 + 6 + 3 + 9 = 30
        let left = render_responsive_keycap_hints_clickable(
            &mut buf,
            50,
            1,
            40,
            hint_sets,
            styles.keycap,
            styles.muted,
            styles.rule,
            false,
            &mut hits,
            Target::Button,
        );
        assert_eq!(left, 20);
        assert_eq!(hits.hit(20, 1), Some(Target::Button(Btn::Refresh)));
        assert_eq!(hits.hit(28, 1), Some(Target::Button(Btn::Refresh)));
        assert_eq!(hits.hit(30, 1), None); // separator
        assert_eq!(hits.hit(32, 1), Some(Target::Button(Btn::Quit)));
        assert_eq!(hits.hit(37, 1), Some(Target::Button(Btn::Quit)));
        assert_eq!(hits.hit(41, 1), None); // None button
    }
}
