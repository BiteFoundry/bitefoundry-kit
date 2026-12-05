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
}

impl ContextMenuItem {
    /// Creates an enabled [`ContextMenuItem`] with an optional right-aligned shortcut hint.
    #[must_use]
    pub fn new(label: impl Into<String>, shortcut: Option<&str>) -> Self {
        Self {
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            enabled: true,
        }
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
    let skip = selection_offset(sel, state.items.len(), visible, 0);
    for (slot, (idx, item)) in state
        .items
        .iter()
        .enumerate()
        .skip(skip)
        .take(visible)
        .enumerate()
    {
        let y = inner.y.saturating_add(u16::try_from(slot).unwrap_or(0));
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
}
