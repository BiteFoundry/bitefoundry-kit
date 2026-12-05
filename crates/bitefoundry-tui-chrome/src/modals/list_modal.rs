//! Selectable list & toggle modal widget powering link pickers, settings drawers,
//! attachment trays, and simple option pickers.

use bitefoundry_theme::SemanticStyles;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use super::{draw_modal_card, fill_selected_row, put_truncated, ModalStyles};
use crate::guard::centered_modal_rect;
use crate::ime::{is_actionable_key, normalize_ime_key};
use crate::text::selection_offset;

const DEFAULT_FOOTER_HINT: &str = "[Enter] Select   [Esc] Close";

/// Single row inside [`ListModalState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListModalItem {
    pub label: String,
    pub value: String,
    /// Optional detail preview rendered in the modal footer when this item is selected.
    pub detail: Option<String>,
    /// Optional checkbox state rendered as `[x]` / `[ ]` for toggle lists (e.g. settings).
    pub checked: Option<bool>,
}

impl ListModalItem {
    /// Creates a [`ListModalItem`] with primary `label` and right-aligned `value`.
    #[must_use]
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            detail: None,
            checked: None,
        }
    }

    /// Attaches a footer detail preview line shown when this row is selected (e.g. full URL).
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Attaches a boolean toggle indicator (`[x]` / `[ ]`).
    #[must_use]
    pub const fn with_checked(mut self, checked: bool) -> Self {
        self.checked = Some(checked);
        self
    }
}

/// Result of handling a [`KeyEvent`] inside [`ListModalState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListModalOutcome {
    /// Primary activation on `items[index]` via `Enter`, `Space`, or a numbered non-checkbox row.
    Activated(usize),
    /// Secondary action (`y`, e.g. yank/copy URL) on `items[index]`.
    Secondary(usize),
    /// The modal consumed the key and remains open.
    Handled,
    /// The user dismissed the modal (`Esc`, `q`, or `Ctrl+C`).
    Closed,
}

/// Stateful selectable list & toggle modal.
#[derive(Debug, Clone)]
pub struct ListModalState {
    pub title: String,
    pub items: Vec<ListModalItem>,
    pub selected: usize,
    pub empty_message: String,
    pub footer_hint: String,
    pub numbered: bool,
}

impl ListModalState {
    /// Creates a new [`ListModalState`] with `title` and `items`.
    #[must_use]
    pub fn new(title: impl Into<String>, items: Vec<ListModalItem>) -> Self {
        Self {
            title: title.into(),
            items,
            selected: 0,
            empty_message: "No items".to_string(),
            footer_hint: DEFAULT_FOOTER_HINT.to_string(),
            numbered: false,
        }
    }

    /// Sets the placeholder text shown when `items` is empty.
    #[must_use]
    pub fn with_empty_message(mut self, msg: impl Into<String>) -> Self {
        self.empty_message = msg.into();
        self
    }

    /// Sets the default footer hint shown when the selected item has no `detail`.
    #[must_use]
    pub fn with_footer_hint(mut self, hint: impl Into<String>) -> Self {
        self.footer_hint = hint.into();
        self
    }

    /// Enables `1.`..`N.` row prefixes (matching `1`..`9` quick-select keys).
    #[must_use]
    pub const fn with_numbered(mut self, numbered: bool) -> Self {
        self.numbered = numbered;
        self
    }

    /// Returns the currently highlighted item, if any.
    #[must_use]
    pub fn current(&self) -> Option<&ListModalItem> {
        self.items.get(self.selected)
    }

    /// Highlights `index` if within bounds.
    pub fn select(&mut self, index: usize) {
        if index < self.items.len() {
            self.selected = index;
        }
    }

    /// Moves selection up with wrap-around.
    pub fn move_up(&mut self) {
        let len = self.items.len();
        if len > 0 {
            self.selected = (self.selected.min(len - 1) + len - 1) % len;
        }
    }

    /// Moves selection down with wrap-around.
    pub fn move_down(&mut self) {
        let len = self.items.len();
        if len > 0 {
            self.selected = (self.selected.min(len - 1) + 1) % len;
        }
    }

    /// Processes a single terminal [`KeyEvent`] (with Korean 2-beolsik IME normalization).
    pub fn handle_key(&mut self, key: KeyEvent) -> ListModalOutcome {
        if !is_actionable_key(key) {
            return ListModalOutcome::Handled;
        }
        let key = normalize_ime_key(key);
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            return ListModalOutcome::Closed;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => ListModalOutcome::Closed,
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                self.move_up();
                ListModalOutcome::Handled
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                self.move_down();
                ListModalOutcome::Handled
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if self.items.is_empty() {
                    ListModalOutcome::Closed
                } else {
                    ListModalOutcome::Activated(self.selected.min(self.items.len() - 1))
                }
            }
            KeyCode::Char('y') => {
                if self.items.is_empty() {
                    ListModalOutcome::Handled
                } else {
                    ListModalOutcome::Secondary(self.selected.min(self.items.len() - 1))
                }
            }
            KeyCode::Char(ch @ '1'..='9') => {
                let idx = usize::from((ch as u8) - b'1');
                if idx < self.items.len() {
                    self.selected = idx;
                    if self.numbered && self.items[idx].checked.is_none() {
                        return ListModalOutcome::Activated(idx);
                    }
                }
                ListModalOutcome::Handled
            }
            _ => ListModalOutcome::Handled,
        }
    }
}

/// Renders a centered, CJK-safe selectable list/toggle modal and returns its painted [`Rect`].
pub fn render_list_modal(
    buf: &mut Buffer,
    area: Rect,
    state: &ListModalState,
    semantic: &SemanticStyles,
) -> Rect {
    let area = area.intersection(buf.area);
    let desired_h = u16::try_from(state.items.len().max(1).saturating_add(4))
        .unwrap_or(20)
        .min(20);
    let rect = centered_modal_rect(area, 78, desired_h);
    if rect.width < 4 || rect.height < 3 {
        return Rect::ZERO;
    }
    let styles = ModalStyles::from_semantic(semantic);
    let inner = draw_modal_card(buf, area, rect, &state.title, &styles);
    if inner.width == 0 || inner.height == 0 {
        return rect;
    }
    let w = usize::from(inner.width);

    if state.items.is_empty() {
        let msg = format!(" {}", state.empty_message);
        put_truncated(buf, inner.x, inner.y, &msg, w, styles.muted);
        return rect;
    }

    let has_footer = inner.height >= 3;
    let visible = if has_footer {
        usize::from(inner.height.saturating_sub(2))
    } else {
        usize::from(inner.height)
    };
    let sel = state.selected.min(state.items.len() - 1);
    let skip = selection_offset(sel, state.items.len(), visible, 0);

    for (row, (idx, item)) in state
        .items
        .iter()
        .enumerate()
        .skip(skip)
        .take(visible)
        .enumerate()
    {
        let y = inner.y.saturating_add(u16::try_from(row).unwrap_or(0));
        let is_sel = idx == sel;
        let (row_style, val_style) = if is_sel {
            fill_selected_row(buf, inner.x, y, inner.width, &styles);
            (styles.selected, styles.selected)
        } else {
            (styles.surface, styles.muted)
        };

        let mut prefix = String::new();
        if let Some(checked) = item.checked {
            prefix.push_str(if checked { "[x] " } else { "[ ] " });
        }
        if state.numbered {
            prefix.push_str(&format!("{}. ", idx + 1));
        }

        let lead = if styles.supports_tonal {
            2usize
        } else {
            1usize
        };
        let val_w = UnicodeWidthStr::width(item.value.as_str()).min(w / 2);
        let right_reserve = if val_w > 0 { val_w + 2 } else { 1 };
        let label_budget = w.saturating_sub(right_reserve + lead);
        let full_left = format!("{prefix}{}", item.label);
        put_truncated(
            buf,
            inner.x.saturating_add(u16::try_from(lead).unwrap_or(1)),
            y,
            &full_left,
            label_budget,
            row_style,
        );
        if val_w > 0 && w > val_w + 1 {
            let vx = inner
                .right()
                .saturating_sub(u16::try_from(val_w + 1).unwrap_or(0));
            put_truncated(buf, vx, y, &item.value, val_w, val_style);
        }
    }

    if has_footer {
        let footer_y = inner.bottom() - 1;
        let (text, style) = match state.items.get(sel).and_then(|i| i.detail.as_deref()) {
            Some(detail) => (format!(" {detail}"), styles.accent),
            None if state.footer_hint == DEFAULT_FOOTER_HINT
                && state.numbered
                && state.items.iter().all(|item| item.checked.is_none()) =>
            {
                (
                    " [1-9/Enter] Select   [Esc] Close".to_string(),
                    styles.muted,
                )
            }
            None => (format!(" {}", state.footer_hint), styles.muted),
        };
        put_truncated(buf, inner.x, footer_y, &text, w, style);
    }

    rect
}

#[cfg(test)]
mod tests {
    use bitefoundry_theme::{editorial_light, SemanticStyles};

    use super::*;

    #[test]
    fn numbered_digits_activate_single_select_and_move_between_checkboxes() {
        let items = || ["First", "Second", "Third"].map(|name| ListModalItem::new(name, ""));
        let mut picker = ListModalState::new("Pick", items().to_vec()).with_numbered(true);
        let digit = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
        assert_eq!(
            picker.handle_key(digit('3')),
            ListModalOutcome::Activated(2)
        );
        assert_eq!(picker.selected, 2);
        assert_eq!(picker.handle_key(digit('9')), ListModalOutcome::Handled);
        assert_eq!(picker.selected, 2);

        let checkboxes = items().map(|item| item.with_checked(false)).to_vec();
        let mut toggles = ListModalState::new("Toggle", checkboxes).with_numbered(true);
        assert_eq!(toggles.handle_key(digit('3')), ListModalOutcome::Handled);
        assert_eq!(toggles.selected, 2);

        let semantic = SemanticStyles::new(editorial_light());
        let area = Rect::new(0, 0, 60, 20);
        for (state, expected) in [
            (picker.clone(), "[1-9/Enter] Select   [Esc] Close"),
            (toggles, DEFAULT_FOOTER_HINT),
            (picker.with_footer_hint("Custom footer"), "Custom footer"),
        ] {
            let mut buf = Buffer::empty(area);
            let modal = render_list_modal(&mut buf, area, &state, &semantic);
            let footer: String = (modal.x..modal.right())
                .map(|x| buf[(x, modal.bottom() - 2)].symbol())
                .collect();
            assert!(footer.contains(expected), "footer row: {footer}");
        }
    }

    #[test]
    fn list_modal_handles_navigation_digits_toggle_secondary_and_render() {
        let items = vec![
            ListModalItem::new("Notifications", "On")
                .with_checked(true)
                .with_detail("Desktop toast alerts"),
            ListModalItem::new("Docs Link", "https://example.com")
                .with_detail("https://example.com/docs"),
            ListModalItem::new("Inline Images", "Off").with_checked(false),
        ];
        let mut state = ListModalState::new("Settings & Links", items).with_numbered(true);

        // Digit '2' jumps to and activates the numbered row without a checkbox.
        assert_eq!(
            state.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE)),
            ListModalOutcome::Activated(1)
        );
        assert_eq!(state.selected, 1);

        // 'y' triggers Secondary(1) (e.g. copy URL); Korean 'ㅛ' maps to 'y'.
        assert_eq!(
            state.handle_key(KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::NONE)),
            ListModalOutcome::Secondary(1)
        );
        // Enter activates index 1.
        assert_eq!(
            state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            ListModalOutcome::Activated(1)
        );
        // Esc closes.
        assert_eq!(
            state.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            ListModalOutcome::Closed
        );

        let semantic = SemanticStyles::new(editorial_light());
        let area = Rect::new(0, 0, 80, 16);
        let mut buf = Buffer::empty(area);
        let rect = render_list_modal(&mut buf, area, &state, &semantic);
        assert!(!rect.is_empty());
    }
}
