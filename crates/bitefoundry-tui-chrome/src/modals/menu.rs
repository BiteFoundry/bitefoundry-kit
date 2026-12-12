//! Anchored popup context menu clamped to the terminal viewport.

use bitefoundry_theme::SemanticStyles;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use super::{draw_modal_shell, fill_selected_row, ModalStyles};
use crate::ime::{is_actionable_key, normalize_ime_key};
use crate::text::{selection_offset, truncate_width};

/// Single entry inside [`ContextMenuState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuItem {
    pub label: String,
    pub shortcut: Option<String>,
    pub enabled: bool,
    separator: bool,
}

impl ContextMenuItem {
    /// Creates an enabled [`ContextMenuItem`] with an optional right-aligned shortcut hint.
    #[must_use]
    pub fn new(label: impl Into<String>, shortcut: Option<&str>) -> Self {
        Self {
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            enabled: true,
            separator: false,
        }
    }

    /// Creates a separator row: a horizontal rule that selection skips and clicks ignore.
    #[must_use]
    pub const fn separator() -> Self {
        Self {
            label: String::new(),
            shortcut: None,
            enabled: false,
            separator: true,
        }
    }

    /// Returns `true` for a row made by [`ContextMenuItem::separator`].
    #[must_use]
    pub const fn is_separator(&self) -> bool {
        self.separator
    }

    /// Marks whether this item can be highlighted and activated.
    #[must_use]
    pub const fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// Result of handling a [`KeyEvent`] inside [`ContextMenuState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextMenuOutcome {
    /// The user activated `items[index]`.
    Selected(usize),
    /// The menu consumed the key and remains open.
    Handled,
    /// The user dismissed the menu (`Esc`, `q`, or `Ctrl+C`).
    Closed,
}

/// Stateful cursor-anchored popup context menu.
#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub title: String,
    pub anchor: (u16, u16),
    pub items: Vec<ContextMenuItem>,
    pub selected: usize,
}

impl ContextMenuState {
    /// Creates a new [`ContextMenuState`] anchored at `(col, row)`, selecting the first enabled item.
    #[must_use]
    pub fn new(title: impl Into<String>, anchor: (u16, u16), items: Vec<ContextMenuItem>) -> Self {
        let first_enabled = items.iter().position(|i| i.enabled).unwrap_or(0);
        Self {
            title: title.into(),
            anchor,
            items,
            selected: first_enabled,
        }
    }

    /// Moves selection forward to the next enabled item (wrapping around).
    pub fn next(&mut self) {
        let len = self.items.len();
        if len == 0 {
            return;
        }
        for step in 1..=len {
            let idx = (self.selected + step) % len;
            if self.items[idx].enabled {
                self.selected = idx;
                return;
            }
        }
    }

    /// Moves selection backward to the previous enabled item (wrapping around).
    pub fn prev(&mut self) {
        let len = self.items.len();
        if len == 0 {
            return;
        }
        for step in 1..=len {
            let idx = (self.selected + len - step) % len;
            if self.items[idx].enabled {
                self.selected = idx;
                return;
            }
        }
    }

    /// Explicitly selects `index` if in bounds and enabled.
    pub fn select(&mut self, index: usize) {
        if self.items.get(index).is_some_and(|i| i.enabled) {
            self.selected = index;
        }
    }

    /// Computes the clamped popup [`Rect`] inside `area` for this menu's items and `anchor`.
    #[must_use]
    pub fn popup_rect(&self, area: Rect) -> Rect {
        let content_w = self
            .items
            .iter()
            .map(|item| {
                UnicodeWidthStr::width(item.label.as_str())
                    + item
                        .shortcut
                        .as_deref()
                        .map_or(0, |s| UnicodeWidthStr::width(s) + 2)
            })
            .max()
            .unwrap_or(16);
        let title_w = UnicodeWidthStr::width(self.title.as_str()).saturating_add(4);
        let desired_w = u16::try_from(content_w.max(title_w).saturating_add(4))
            .unwrap_or(48)
            .clamp(20, 48);
        let desired_h =
            u16::try_from(self.items.len().max(1).saturating_add(2)).unwrap_or(u16::MAX);
        anchored_popup_rect(area, self.anchor, desired_w, desired_h)
    }

    /// Screen rows of the visible items inside `area`, as `(row_rect, item_index)`, for mouse
    /// hit-testing. Matches what [`render_context_menu`] paints for the same `area`, scrolling
    /// included. Separator rows are left out; disabled items are listed, so check `enabled`
    /// (or call [`ContextMenuState::select`], which ignores them) before activating one.
    #[must_use]
    pub fn item_hit_rects(&self, area: Rect) -> Vec<(Rect, usize)> {
        let inner = self.inner_rect(area);
        let (skip, visible) = self.visible_window(inner);
        (inner.y..)
            .zip(self.items.iter().enumerate().skip(skip).take(visible))
            .filter(|(_, (_, item))| !item.separator)
            .map(|(y, (idx, _))| (Rect::new(inner.x, y, inner.width, 1), idx))
            .collect()
    }

    /// The item area inside the popup shell; empty when the popup is too small to draw.
    fn inner_rect(&self, area: Rect) -> Rect {
        let rect = self.popup_rect(area);
        if rect.width < 4 || rect.height < 3 {
            return Rect::ZERO;
        }
        Rect::new(rect.x + 1, rect.y + 1, rect.width - 2, rect.height - 2)
    }

    /// First visible item index and how many rows fit in `inner`.
    fn visible_window(&self, inner: Rect) -> (usize, usize) {
        let visible = usize::from(inner.height);
        let sel = self.selected.min(self.items.len().saturating_sub(1));
        (selection_offset(sel, self.items.len(), visible, 0), visible)
    }

    /// Processes a single terminal [`KeyEvent`] (with Korean 2-beolsik IME normalization).
    pub fn handle_key(&mut self, key: KeyEvent) -> ContextMenuOutcome {
        if !is_actionable_key(key) {
            return ContextMenuOutcome::Handled;
        }
        let key = normalize_ime_key(key);
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            return ContextMenuOutcome::Closed;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => ContextMenuOutcome::Closed,
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                self.prev();
                ContextMenuOutcome::Handled
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.next();
                ContextMenuOutcome::Handled
            }
            KeyCode::Enter | KeyCode::Char(' ') => match self.items.get(self.selected) {
                Some(item) if item.enabled => ContextMenuOutcome::Selected(self.selected),
                Some(_) => ContextMenuOutcome::Handled,
                None => ContextMenuOutcome::Closed,
            },
            _ => ContextMenuOutcome::Handled,
        }
    }
}

/// Positions a `width x height` popup anchored at `(col, row)`, clamping both size and origin
/// so the popup never overflows `area`.
#[must_use]
pub fn anchored_popup_rect(area: Rect, anchor: (u16, u16), width: u16, height: u16) -> Rect {
    if area.width == 0 || area.height == 0 || width == 0 || height == 0 {
        return Rect::ZERO;
    }
    let w = width.min(area.width);
    let h = height.min(area.height);
    let max_x = area.x.saturating_add(area.width.saturating_sub(w));
    let max_y = area.y.saturating_add(area.height.saturating_sub(h));
    let x = anchor.0.clamp(area.x, max_x);
    let y = anchor.1.clamp(area.y, max_y);
    Rect::new(x, y, w, h)
}

/// Renders an anchored, CJK-safe popup context menu and returns its painted [`Rect`].
pub fn render_context_menu(
    buf: &mut Buffer,
    area: Rect,
    state: &ContextMenuState,
    semantic: &SemanticStyles,
) -> Rect {
    let area = area.intersection(buf.area);
    let rect = state.popup_rect(area);
    if rect.width < 4 || rect.height < 3 {
        return Rect::ZERO;
    }
    let styles = ModalStyles::from_semantic(semantic);
    let title = if state.title.is_empty() {
        "Menu"
    } else {
        state.title.as_str()
    };
    let inner = draw_modal_shell(buf, rect, title, &styles);
    let visible = usize::from(inner.height);
    let w = usize::from(inner.width);
    if visible == 0 || w == 0 || state.items.is_empty() {
        return rect;
    }

    let sel = state.selected.min(state.items.len() - 1);
    let (skip, _) = state.visible_window(inner);
    for (slot, (idx, item)) in state
        .items
        .iter()
        .enumerate()
        .skip(skip)
        .take(visible)
        .enumerate()
    {
        let y = inner.y.saturating_add(u16::try_from(slot).unwrap_or(0));
        if item.separator {
            for x in inner.x..inner.right() {
                buf[(x, y)].set_symbol("─").set_style(styles.muted);
            }
            continue;
        }
        let is_sel = idx == sel && item.enabled;
        let (label_style, hint_style) = if is_sel {
            fill_selected_row(buf, inner.x, y, inner.width, &styles);
            (styles.selected, styles.selected)
        } else if !item.enabled {
            (styles.muted, styles.muted)
        } else {
            (styles.surface, styles.muted)
        };
        let lead = if styles.supports_tonal {
            2usize
        } else {
            1usize
        };
        let hint = item.shortcut.as_deref().unwrap_or("");
        let hint_w = UnicodeWidthStr::width(hint);
        let right_reserve = if hint_w > 0 { hint_w + 2 } else { 1 };
        let label_budget = w.saturating_sub(right_reserve + lead);
        let label = truncate_width(&item.label, label_budget);
        buf.set_stringn(
            inner.x.saturating_add(u16::try_from(lead).unwrap_or(1)),
            y,
            &label,
            label_budget,
            label_style,
        );
        if hint_w > 0 && w > hint_w + 1 {
            let hx = inner
                .right()
                .saturating_sub(u16::try_from(hint_w + 1).unwrap_or(0));
            buf.set_stringn(hx, y, hint, hint_w, hint_style);
        }
    }
    rect
}

#[cfg(test)]
mod tests {
    use bitefoundry_theme::{editorial_light, SemanticStyles};

    use super::*;

    #[test]
    fn context_menu_clamps_anchor_skips_disabled_and_activates() {
        let area = Rect::new(0, 0, 40, 12);
        let clamped = anchored_popup_rect(area, (38, 11), 24, 6);
        assert_eq!(clamped, Rect::new(16, 6, 24, 6));

        let items = vec![
            ContextMenuItem::new("Reply", Some("r")),
            ContextMenuItem::new("Edit", Some("e")).with_enabled(false),
            ContextMenuItem::new("Delete", Some("d")),
        ];
        let mut menu = ContextMenuState::new("Message", (35, 10), items);
        assert_eq!(menu.selected, 0);

        // Moving down skips disabled item index 1 and lands on index 2.
        menu.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(menu.selected, 2);
        assert_eq!(
            menu.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            ContextMenuOutcome::Selected(2)
        );
        // Korean IME 'ㅂ' -> 'q' closes.
        assert_eq!(
            menu.handle_key(KeyEvent::new(KeyCode::Char('ㅂ'), KeyModifiers::NONE)),
            ContextMenuOutcome::Closed
        );

        let semantic = SemanticStyles::new(editorial_light());
        let mut buf = Buffer::empty(area);
        let rect = render_context_menu(&mut buf, area, &menu, &semantic);
        assert!(rect.right() <= area.right());
        assert!(rect.bottom() <= area.bottom());
    }

    fn menu_with_separator() -> ContextMenuState {
        let mut items: Vec<_> = ["Cut", "Copy", "Paste", "Rename", "Share", "Delete", "Info"]
            .into_iter()
            .map(|label| ContextMenuItem::new(label, None))
            .collect();
        items.insert(3, ContextMenuItem::separator());
        ContextMenuState::new("Edit", (2, 0), items)
    }

    #[test]
    fn separator_is_skipped_by_selection_and_rendered_as_rule() {
        let sep = ContextMenuItem::separator();
        assert!(sep.is_separator());
        assert!(!sep.enabled);
        assert!(!ContextMenuItem::new("Cut", None).is_separator());
        // A disabled item is still not a separator.
        assert!(!ContextMenuItem::new("Cut", None)
            .with_enabled(false)
            .is_separator());

        let mut menu = menu_with_separator();
        menu.select(2);
        menu.next();
        assert_eq!(menu.selected, 4);
        menu.prev();
        assert_eq!(menu.selected, 2);
        menu.select(3);
        assert_eq!(menu.selected, 2);

        // A leading separator is never the initial selection.
        let leading = ContextMenuState::new(
            "",
            (0, 0),
            vec![
                ContextMenuItem::separator(),
                ContextMenuItem::new("Open", None),
            ],
        );
        assert_eq!(leading.selected, 1);

        let area = Rect::new(0, 0, 40, 12);
        let semantic = SemanticStyles::new(editorial_light());
        let mut buf = Buffer::empty(area);
        let rect = render_context_menu(&mut buf, area, &menu, &semantic);
        assert_eq!(rect, Rect::new(2, 0, 20, 10));
        // Item 3 sits on the fourth inner row and spans the whole inner width.
        for x in 3..21 {
            assert_eq!(buf[(x, 4)].symbol(), "─", "column {x}");
        }
        let row = |y: u16| -> String { (3..21).map(|x| buf[(x, y)].symbol()).collect() };
        assert!(row(3).contains("Paste"));
        assert!(row(5).contains("Rename"));
    }

    #[test]
    fn item_hit_rects_follow_scroll_offset_and_omit_separators() {
        let mut menu = menu_with_separator();
        let row = |y: u16, idx: usize| (Rect::new(3, y, 18, 1), idx);

        // Tall enough for every row: the separator (item 3, row 4) leaves a gap.
        assert_eq!(
            menu.item_hit_rects(Rect::new(0, 0, 40, 12)),
            [
                row(1, 0),
                row(2, 1),
                row(3, 2),
                row(5, 4),
                row(6, 5),
                row(7, 6),
                row(8, 7)
            ]
        );

        // Four rows fit: the window is items 0..4, whose last row is the separator.
        let area = Rect::new(0, 0, 40, 6);
        assert_eq!(menu.item_hit_rects(area), [row(1, 0), row(2, 1), row(3, 2)]);

        // Selecting item 4 scrolls the window to items 1..5.
        menu.select(4);
        assert_eq!(menu.item_hit_rects(area), [row(1, 1), row(2, 2), row(4, 4)]);
        // The hit rows are the rows the renderer paints.
        let semantic = SemanticStyles::new(editorial_light());
        let mut buf = Buffer::empty(area);
        render_context_menu(&mut buf, area, &menu, &semantic);
        let text = |y: u16| -> String { (3..21).map(|x| buf[(x, y)].symbol()).collect() };
        assert!(text(1).contains("Copy"));
        assert!(text(2).contains("Paste"));
        assert_eq!(buf[(10, 3)].symbol(), "─");
        assert!(text(4).contains("Rename"));

        menu.select(7);
        assert_eq!(
            menu.item_hit_rects(area),
            [row(1, 4), row(2, 5), row(3, 6), row(4, 7)]
        );

        // Too small to draw: nothing to hit.
        assert!(menu.item_hit_rects(Rect::new(0, 0, 3, 2)).is_empty());
        assert!(ContextMenuState::new("", (0, 0), Vec::new())
            .item_hit_rects(area)
            .is_empty());
    }
}
