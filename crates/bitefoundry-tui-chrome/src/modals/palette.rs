//! Generic fuzzy/substring-filtered command & omni-switcher palette modal.

use bitefoundry_theme::SemanticStyles;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

use super::{draw_modal_card, fill_selected_row, put_truncated, ModalStyles};
use crate::guard::centered_modal_rect;
use crate::ime::{is_actionable_key, printable_text_char};
use crate::text::{selection_offset, truncate_width};

/// Single searchable item in [`PaletteState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    pub label: String,
    pub detail: String,
    pub shortcut: String,
    pub priority: i32,
}

impl PaletteEntry {
    /// Creates a [`PaletteEntry`] with a display `label` and optional right-aligned `shortcut`.
    #[must_use]
    pub fn new(label: impl Into<String>, shortcut: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            detail: String::new(),
            shortcut: shortcut.into(),
            priority: 0,
        }
    }

    /// Attaches searchable alias/group detail text.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    /// Sets a base tie-breaking priority bonus (higher ranks earlier).
    #[must_use]
    pub const fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }
}

/// Result of handling a [`KeyEvent`] inside [`PaletteState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteOutcome {
    /// The user activated the entry at this original index in `PaletteState::entries`.
    Selected(usize),
    /// The modal consumed the key and remains open.
    Handled,
    /// The user dismissed the palette (`Esc` or `Ctrl+C`).
    Closed,
}

/// Stateful fuzzy/substring-filtered command palette modal.
#[derive(Debug, Clone, Default)]
pub struct PaletteState {
    pub title: String,
    pub placeholder: String,
    pub query: String,
    pub entries: Vec<PaletteEntry>,
    pub selected: usize,
}

impl PaletteState {
    /// Creates a new [`PaletteState`] with `title` and candidate `entries`.
    #[must_use]
    pub fn new(title: impl Into<String>, entries: Vec<PaletteEntry>) -> Self {
        Self {
            title: title.into(),
            placeholder: "Type to filter…".to_string(),
            query: String::new(),
            entries,
            selected: 0,
        }
    }

    /// Sets the muted placeholder shown when `query` is empty.
    #[must_use]
    pub fn with_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Replaces the candidate entries and clamps `selected`.
    pub fn set_entries(&mut self, entries: Vec<PaletteEntry>) {
        self.entries = entries;
        self.selected = 0;
    }

    /// Returns original indices into `self.entries` matching `self.query`, sorted by
    /// match quality (`prefix > substring > fuzzy`) plus `entry.priority`.
    #[must_use]
    pub fn filtered_indices(&self) -> Vec<usize> {
        let needle = self.query.trim().to_lowercase();
        let mut scored: Vec<(i32, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                if needle.is_empty() {
                    return Some((entry.priority, idx));
                }
                let label_l = entry.label.to_lowercase();
                let detail_l = entry.detail.to_lowercase();
                let short_l = entry.shortcut.to_lowercase();
                let bonus = if label_l.starts_with(&needle) || detail_l.starts_with(&needle) {
                    400
                } else if label_l.contains(&needle)
                    || detail_l.contains(&needle)
                    || short_l.contains(&needle)
                {
                    200
                } else if fuzzy_matches(&label_l, &needle)
                    || (!detail_l.is_empty() && fuzzy_matches(&detail_l, &needle))
                    || fuzzy_matches(&short_l, &needle)
                {
                    80
                } else {
                    return None;
                };
                Some((bonus + entry.priority, idx))
            })
            .collect();

        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| self.entries[a.1].label.cmp(&self.entries[b.1].label))
                .then_with(|| a.1.cmp(&b.1))
        });
        scored.into_iter().map(|(_, idx)| idx).collect()
    }

    /// Returns the original `entries` index of the currently highlighted filtered row.
    #[must_use]
    pub fn selected_entry_index(&self) -> Option<usize> {
        let indices = self.filtered_indices();
        if indices.is_empty() {
            return None;
        }
        indices.get(self.selected.min(indices.len() - 1)).copied()
    }

    /// Selects a row index within the current filtered list.
    pub fn select(&mut self, filtered_index: usize) {
        let len = self.filtered_indices().len();
        if filtered_index < len {
            self.selected = filtered_index;
        }
    }

    /// Appends pasted text (newlines stripped) to the query string.
    pub fn handle_paste(&mut self, text: &str) {
        let clean = text.replace(['\r', '\n'], "");
        if !clean.is_empty() {
            self.query.push_str(&clean);
            self.selected = 0;
        }
    }

    /// Processes a single terminal [`KeyEvent`].
    pub fn handle_key(&mut self, key: KeyEvent) -> PaletteOutcome {
        if !is_actionable_key(key) {
            return PaletteOutcome::Handled;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            return PaletteOutcome::Closed;
        }
        match key.code {
            KeyCode::Esc => PaletteOutcome::Closed,
            KeyCode::Up | KeyCode::BackTab => {
                let len = self.filtered_indices().len();
                if len > 0 {
                    self.selected = (self.selected.min(len - 1) + len - 1) % len;
                }
                PaletteOutcome::Handled
            }
            KeyCode::Down | KeyCode::Tab => {
                let len = self.filtered_indices().len();
                if len > 0 {
                    self.selected = (self.selected.min(len - 1) + 1) % len;
                }
                PaletteOutcome::Handled
            }
            KeyCode::Backspace => {
                self.query.pop();
                self.selected = 0;
                PaletteOutcome::Handled
            }
            KeyCode::Enter => match self.selected_entry_index() {
                Some(orig_idx) => PaletteOutcome::Selected(orig_idx),
                None => PaletteOutcome::Handled,
            },
            _ => {
                if let Some(ch) = printable_text_char(key) {
                    self.query.push(ch);
                    self.selected = 0;
                }
                PaletteOutcome::Handled
            }
        }
    }
}

/// Ordered-subsequence fuzzy matcher (`needle` characters appear in order inside `haystack`).
#[must_use]
pub fn fuzzy_matches(haystack: &str, needle: &str) -> bool {
    let mut chars = needle.chars();
    let Some(mut target) = chars.next() else {
        return true;
    };
    for ch in haystack.chars() {
        if ch == target {
            match chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

/// Renders a centered, CJK-safe command palette modal and returns its painted [`Rect`].
pub fn render_palette_modal(
    buf: &mut Buffer,
    area: Rect,
    state: &PaletteState,
    semantic: &SemanticStyles,
) -> Rect {
    let area = area.intersection(buf.area);
    let rect = centered_modal_rect(area, 72, 20);
    if rect.width < 4 || rect.height < 3 {
        return Rect::ZERO;
    }
    let styles = ModalStyles::from_semantic(semantic);
    let title = if state.title.is_empty() {
        "Command Palette · Enter Run · Esc Close"
    } else {
        state.title.as_str()
    };
    let inner = draw_modal_card(buf, area, rect, title, &styles);
    if inner.width == 0 || inner.height == 0 {
        return rect;
    }
    let w = usize::from(inner.width);

    // Row 0: query input
    buf.set_stringn(inner.x, inner.y, " > ", w.min(3), styles.title);
    let qx = inner.x.saturating_add(3);
    let qw = w.saturating_sub(3);
    if qw > 0 {
        if state.query.is_empty() {
            put_truncated(buf, qx, inner.y, &state.placeholder, qw, styles.muted);
        } else {
            let line = format!("{}▏", state.query);
            put_truncated(buf, qx, inner.y, &line, qw, styles.surface);
        }
    }

    if inner.height < 3 {
        return rect;
    }
    let list_y = inner.y + 2;
    let visible = usize::from(inner.bottom().saturating_sub(list_y));
    let filtered = state.filtered_indices();
    if filtered.is_empty() {
        put_truncated(buf, inner.x, list_y, " No matching items", w, styles.muted);
        return rect;
    }

    let sel = state.selected.min(filtered.len() - 1);
    let skip = selection_offset(sel, filtered.len(), visible, 0);
    for (row, (f_idx, &orig_idx)) in filtered
        .iter()
        .enumerate()
        .skip(skip)
        .take(visible)
        .enumerate()
    {
        let y = list_y.saturating_add(u16::try_from(row).unwrap_or(0));
        let item = &state.entries[orig_idx];
        let is_sel = f_idx == sel;
        let row_style = if is_sel {
            fill_selected_row(buf, inner.x, y, inner.width, &styles);
            styles.selected
        } else {
            styles.surface
        };
        let short_w = UnicodeWidthStr::width(item.shortcut.as_str()).min(18);
        let right_reserve = if short_w > 0 { short_w + 3 } else { 1 };
        let lead = if styles.supports_tonal {
            2usize
        } else {
            1usize
        };
        let label_budget = w.saturating_sub(right_reserve + lead);
        let label = truncate_width(&item.label, label_budget);
        buf.set_stringn(
            inner.x.saturating_add(u16::try_from(lead).unwrap_or(1)),
            y,
            label,
            label_budget,
            row_style,
        );
        if short_w > 0 && w > short_w + 2 {
            let sx = inner
                .right()
                .saturating_sub(u16::try_from(short_w + 1).unwrap_or(0));
            let sstyle = if is_sel {
                styles.selected
            } else {
                styles.muted
            };
            put_truncated(buf, sx, y, &item.shortcut, short_w, sstyle);
        }
    }
    rect
}

#[cfg(test)]
mod tests {
    use bitefoundry_theme::{editorial_dark, SemanticStyles};

    use super::*;

    #[test]
    fn palette_filters_ranks_fuzzy_matches_and_selects_original_index() {
        let entries = vec![
            PaletteEntry::new("Quit Application", "q").with_detail("General"),
            PaletteEntry::new("Cycle Color Theme", "Ctrl+T").with_detail("Appearance"),
            PaletteEntry::new("Toggle Pane Zoom", "z").with_detail("View"),
            PaletteEntry::new("Engineering › #general", "4 unread")
                .with_detail("Engineering/general")
                .with_priority(100),
        ];
        let mut state = PaletteState::new("Omni-Switcher", entries);

        // Fuzzy subsequence match `eng/gen` finds Engineering/general (original index 3).
        state.handle_paste("eng/gen");
        assert_eq!(state.filtered_indices(), vec![3]);
        assert_eq!(
            state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            PaletteOutcome::Selected(3)
        );

        // Clear query and filter by `zoom`.
        state.query.clear();
        for ch in "zoom".chars() {
            state.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!(state.filtered_indices(), vec![2]);

        // Esc closes cleanly.
        assert_eq!(
            state.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            PaletteOutcome::Closed
        );

        let semantic = SemanticStyles::new(editorial_dark());
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        let rect = render_palette_modal(&mut buf, area, &state, &semantic);
        assert!(!rect.is_empty());
    }
}
