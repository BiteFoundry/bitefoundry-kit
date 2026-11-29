//! Live-preview interactive Ratatui Theme Picker modal and state controller.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::builtin::{normalize_theme_id, resolve_builtin_alias};
use crate::loader::{ThemeCatalog, ThemeEntry, ThemeSource};
use crate::tokens::ThemeTokens;

/// Interactive state for the live-preview Theme Picker modal.
#[derive(Debug, Clone)]
pub struct ThemePickerState {
    /// Complete ordered list of available themes.
    pub entries: Vec<ThemeEntry>,
    /// Indices into `entries` currently matching `query`.
    pub filtered: Vec<usize>,
    /// Index into `filtered` currently highlighted.
    pub selected: usize,
    /// Top visible row offset into `filtered`.
    pub scroll: usize,
    /// Active live search filter text.
    pub query: String,
    /// Whether the user is actively typing into the filter bar.
    pub filter_active: bool,
    /// Theme ID active when the picker was opened (used by `Esc` to revert cleanly).
    pub original_id: Option<String>,
    /// Currently saved/active theme ID shown with an indicator badge.
    pub active_id: String,
}

impl ThemePickerState {
    /// Creates a new picker state pre-selecting `current_id` and recording it for `Esc` revert.
    pub fn new(catalog: ThemeCatalog, current_id: &str) -> Self {
        let entries = catalog.entries;
        let filtered: Vec<usize> = (0..entries.len()).collect();

        let norm = normalize_theme_id(current_id);
        let alias = resolve_builtin_alias(current_id);

        let matched_idx = entries
            .iter()
            .position(|e| e.id == norm)
            .or_else(|| entries.iter().position(|e| e.id == alias));

        let active_id = matched_idx
            .and_then(|i| entries.get(i))
            .map(|e| e.id.clone())
            .unwrap_or_else(|| {
                if norm.is_empty() {
                    "default".to_string()
                } else {
                    norm
                }
            });

        let selected = matched_idx.unwrap_or(0);

        Self {
            entries,
            filtered,
            selected,
            scroll: 0,
            query: String::new(),
            filter_active: false,
            original_id: Some(active_id.clone()),
            active_id,
        }
    }

    /// Moves selection up by one item and returns the newly highlighted entry for live preview.
    pub fn move_up(&mut self) -> Option<&ThemeEntry> {
        if self.filtered.is_empty() {
            return None;
        }
        self.selected = self.selected.saturating_sub(1);
        if self.selected < self.scroll {
            self.scroll = self.selected;
        }
        self.selected_entry()
    }

    /// Moves selection down by one item and returns the newly highlighted entry for live preview.
    pub fn move_down(&mut self) -> Option<&ThemeEntry> {
        if self.filtered.is_empty() {
            return None;
        }
        let last = self.filtered.len().saturating_sub(1);
        if self.selected < last {
            self.selected += 1;
        }
        self.selected_entry()
    }

    /// Moves selection up by `n` rows and returns the newly highlighted entry for live preview.
    pub fn page_up(&mut self, n: usize) -> Option<&ThemeEntry> {
        if self.filtered.is_empty() {
            return None;
        }
        self.selected = self.selected.saturating_sub(n.max(1));
        if self.selected < self.scroll {
            self.scroll = self.selected;
        }
        self.selected_entry()
    }

    /// Moves selection down by `n` rows and returns the newly highlighted entry for live preview.
    pub fn page_down(&mut self, n: usize) -> Option<&ThemeEntry> {
        if self.filtered.is_empty() {
            return None;
        }
        let last = self.filtered.len().saturating_sub(1);
        self.selected = (self.selected + n.max(1)).min(last);
        self.selected_entry()
    }

    /// Appends a character to the live filter query and returns the top matching entry.
    pub fn push_filter_char(&mut self, c: char) -> Option<&ThemeEntry> {
        self.filter_active = true;
        self.query.push(c);
        self.recompute_filter(false);
        self.selected_entry()
    }

    /// Removes the last character from the live filter query and returns the highlighted entry.
    pub fn pop_filter_char(&mut self) -> Option<&ThemeEntry> {
        self.query.pop();
        if self.query.is_empty() {
            self.filter_active = false;
        }
        self.recompute_filter(false);
        self.selected_entry()
    }

    /// Clears the live filter query, restoring all themes and returning the highlighted entry.
    pub fn clear_filter(&mut self) -> Option<&ThemeEntry> {
        self.query.clear();
        self.filter_active = false;
        self.recompute_filter(true);
        self.selected_entry()
    }

    /// Returns the currently highlighted theme entry, if any.
    pub fn selected_entry(&self) -> Option<&ThemeEntry> {
        self.filtered
            .get(self.selected)
            .and_then(|&idx| self.entries.get(idx))
    }

    /// Returns the theme ID that was active before opening the picker (for `Esc` revert).
    pub fn original_id(&self) -> Option<&str> {
        self.original_id.as_deref()
    }

    /// Returns the original [`ThemeEntry`] matching `original_id`, if still present in the catalog.
    pub fn original_entry(&self) -> Option<&ThemeEntry> {
        let orig = self.original_id.as_deref()?;
        self.entries.iter().find(|e| e.id == orig)
    }

    /// Commits the currently selected entry as `active_id` and returns it.
    pub fn confirm(&mut self) -> Option<&ThemeEntry> {
        let id = self.selected_entry()?.id.clone();
        self.active_id = id;
        self.selected_entry()
    }

    fn recompute_filter(&mut self, prefer_active: bool) {
        let needle = self.query.trim().to_ascii_lowercase();
        let prev_id = self.selected_entry().map(|e| e.id.clone());

        if needle.is_empty() {
            self.filtered = (0..self.entries.len()).collect();
        } else {
            self.filtered = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry_matches(entry, &needle))
                .map(|(idx, _)| idx)
                .collect();
        }

        self.scroll = 0;
        if self.filtered.is_empty() {
            self.selected = 0;
            return;
        }

        let target_id = if prefer_active {
            Some(self.active_id.as_str())
        } else {
            prev_id.as_deref()
        };

        self.selected = target_id
            .and_then(|id| {
                self.filtered
                    .iter()
                    .position(|&entry_idx| self.entries[entry_idx].id == id)
            })
            .unwrap_or(0);
    }
}

fn entry_matches(entry: &ThemeEntry, needle: &str) -> bool {
    if entry.id.to_ascii_lowercase().contains(needle)
        || entry.label.to_ascii_lowercase().contains(needle)
    {
        return true;
    }
    let mode_tag = mode_badge(entry);
    if mode_tag.to_ascii_lowercase().contains(needle) {
        return true;
    }
    if matches!(entry.source, ThemeSource::User(_)) && "user".contains(needle) {
        return true;
    }
    false
}

fn mode_badge(entry: &ThemeEntry) -> &'static str {
    if entry.tokens.is_terminal_inherit() {
        "[Term]"
    } else if entry.is_light {
        "[Light]"
    } else {
        "[Dark]"
    }
}

/// Renders the centered, live-preview Theme Picker modal into `frame`.
///
/// Responsive from compact `80x24` terminals up to wide `120x36+` screens, with deterministic
/// output (no timestamps or filesystem paths) suitable for `insta` snapshot testing.
pub fn draw_theme_picker(
    frame: &mut Frame,
    area: Rect,
    state: &ThemePickerState,
    tokens: &ThemeTokens,
) {
    if area.width < 12 || area.height < 6 {
        return;
    }

    let modal_w = area.width.saturating_sub(4).clamp(36.min(area.width), 66);
    let modal_h = area.height.saturating_sub(2).clamp(10.min(area.height), 22);
    let modal_x = area.x + area.width.saturating_sub(modal_w) / 2;
    let modal_y = area.y + area.height.saturating_sub(modal_h) / 2;
    let modal = Rect::new(modal_x, modal_y, modal_w, modal_h);

    frame.render_widget(Clear, modal);

    let bg = if tokens.no_color {
        Color::Reset
    } else if tokens.bg_elevated != Color::Reset {
        tokens.bg_elevated
    } else {
        tokens.bg_canvas
    };
    let modal_style = if tokens.no_color {
        Style::default()
    } else {
        Style::default().bg(bg).fg(tokens.fg_primary)
    };

    let title = format!(" Theme Picker ({}) ", state.filtered.len());
    let block = Block::default()
        .title(Span::styled(title, tokens.title_style(true)))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(tokens.border_style(true))
        .style(modal_style);

    let inner = block.inner(modal);
    frame.render_widget(block, modal);

    if inner.width == 0 || inner.height < 3 {
        return;
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner);

    render_filter_bar(frame, chunks[0], state, tokens, modal_style);
    render_theme_list(frame, chunks[1], state, tokens, modal_style);
    render_footer(frame, chunks[2], tokens, modal_style);
}

fn render_filter_bar(
    frame: &mut Frame,
    area: Rect,
    state: &ThemePickerState,
    tokens: &ThemeTokens,
    base_style: Style,
) {
    let line = if state.filter_active || !state.query.is_empty() {
        let prompt_style = tokens.accent_style().add_modifier(Modifier::BOLD);
        let text_style = if tokens.no_color {
            Style::default()
        } else {
            Style::default().fg(tokens.fg_primary)
        };
        let cursor = if state.filter_active { "▏" } else { "" };
        Line::from(vec![
            Span::styled(" / ", prompt_style),
            Span::styled(state.query.as_str(), text_style),
            Span::styled(cursor, prompt_style),
        ])
    } else {
        Line::from(vec![
            Span::styled(" / ", tokens.accent_style()),
            Span::styled("Type / to filter themes...", tokens.muted_style()),
        ])
    };
    frame.render_widget(Paragraph::new(line).style(base_style), area);
}

fn render_theme_list(
    frame: &mut Frame,
    area: Rect,
    state: &ThemePickerState,
    tokens: &ThemeTokens,
    base_style: Style,
) {
    let visible_rows = area.height as usize;
    if visible_rows == 0 {
        return;
    }

    if state.filtered.is_empty() {
        let msg = format!("  No themes matching {:?}", state.query);
        let line = Line::from(Span::styled(msg, tokens.muted_style()));
        frame.render_widget(Paragraph::new(line).style(base_style), area);
        return;
    }

    let mut scroll = state.scroll;
    if state.selected < scroll {
        scroll = state.selected;
    } else if state.selected >= scroll + visible_rows {
        scroll = state.selected + 1 - visible_rows;
    }

    let width = area.width as usize;
    // Reserve space for: marker(2) + swatches(15) + mode badge(8) + optional [User](7) + padding(2)
    let show_user_badge = state
        .filtered
        .iter()
        .any(|&idx| matches!(state.entries[idx].source, ThemeSource::User(_)));
    let right_cols = 15 + 8 + if show_user_badge { 7 } else { 0 } + 2;
    let label_width = width.saturating_sub(2 + right_cols).clamp(12, 24);

    let mut lines = Vec::with_capacity(visible_rows);
    for (row_offset, &entry_idx) in state
        .filtered
        .iter()
        .skip(scroll)
        .take(visible_rows)
        .enumerate()
    {
        let filtered_pos = scroll + row_offset;
        let is_selected = filtered_pos == state.selected;
        let entry = &state.entries[entry_idx];
        let is_active = entry.id == state.active_id;

        let row_style = if is_selected {
            tokens.nav_selection_style()
        } else {
            base_style
        };

        let marker = if is_selected {
            "▶ "
        } else if is_active {
            "• "
        } else {
            "  "
        };
        let marker_style = if is_selected {
            row_style
        } else if is_active {
            tokens.accent_style()
        } else {
            tokens.muted_style()
        };

        let label_text = fit_label(&entry.label, label_width);
        let label_style = if is_selected {
            row_style
        } else if is_active {
            base_style.add_modifier(Modifier::BOLD)
        } else {
            base_style
        };

        let mut spans = Vec::with_capacity(14);
        spans.push(Span::styled(marker, marker_style));
        spans.push(Span::styled(label_text, label_style));
        spans.push(Span::styled(" ", row_style));

        // 5 live color swatch chips (`██` in the entry's actual colors)
        for swatch in entry.tokens.swatches() {
            if tokens.no_color {
                spans.push(Span::styled("▪▪", row_style));
            } else if swatch == Color::Reset {
                let inherit_style = if is_selected {
                    row_style.fg(tokens.fg_muted)
                } else {
                    base_style.fg(tokens.fg_muted)
                };
                spans.push(Span::styled("░░", inherit_style));
            } else {
                let chip_style = if is_selected {
                    row_style.fg(swatch)
                } else {
                    base_style.fg(swatch)
                };
                spans.push(Span::styled("██", chip_style));
            }
            spans.push(Span::styled(" ", row_style));
        }

        let badge = format!("{:<7}", mode_badge(entry));
        let badge_style = if is_selected {
            row_style
        } else {
            tokens.muted_style()
        };
        spans.push(Span::styled(badge, badge_style));

        if matches!(entry.source, ThemeSource::User(_)) {
            let user_style = if is_selected {
                row_style
            } else {
                tokens.accent_style()
            };
            spans.push(Span::styled(" [User]", user_style));
        } else if show_user_badge {
            spans.push(Span::styled("       ", row_style));
        }

        lines.push(Line::from(spans).style(row_style));
    }

    frame.render_widget(Paragraph::new(lines).style(base_style), area);
}

fn render_footer(frame: &mut Frame, area: Rect, tokens: &ThemeTokens, base_style: Style) {
    let hint = if area.width >= 54 {
        " ↑/↓ Live Preview · Enter Save · / Filter · Esc Revert"
    } else {
        " ↑/↓ Preview · Enter Save · / Filter · Esc"
    };
    let line = Line::from(Span::styled(hint, tokens.muted_style()));
    frame.render_widget(Paragraph::new(line).style(base_style), area);
}

fn fit_label(label: &str, max_chars: usize) -> String {
    let count = label.chars().count();
    if count <= max_chars {
        let pad = max_chars - count;
        format!("{label}{}", " ".repeat(pad))
    } else if max_chars <= 1 {
        "…".to_string()
    } else {
        let truncated: String = label.chars().take(max_chars - 1).collect();
        format!("{truncated}…")
    }
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    use crate::builtin;
    use crate::loader::{discover_themes, parse_theme_toml};

    use super::*;

    fn builtin_catalog() -> ThemeCatalog {
        discover_themes(&[])
    }

    fn buffer_to_string(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let area = buf.area;
        let mut out = String::new();
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn picker_preselects_current_theme_and_supports_live_preview_and_revert() {
        let catalog = builtin_catalog();
        let mut state = ThemePickerState::new(catalog, "tokyo_night");

        assert_eq!(state.original_id(), Some("tokyo-night"));
        assert_eq!(state.selected_entry().unwrap().id, "tokyo-night");

        let next = state.move_down().unwrap();
        assert_eq!(next.id, "gruvbox-dark");

        let prev = state.move_up().unwrap();
        assert_eq!(prev.id, "tokyo-night");

        let jumped_down = state.page_down(5).unwrap();
        assert_eq!(jumped_down.id, "everforest-dark");

        let jumped_up = state.page_up(20).unwrap();
        assert_eq!(jumped_up.id, "default");

        // Original theme remains intact for Esc revert.
        assert_eq!(state.original_id(), Some("tokyo-night"));
        assert_eq!(state.original_entry().unwrap().id, "tokyo-night");
    }

    #[test]
    fn picker_live_filters_and_clears_cleanly() {
        let catalog = builtin_catalog();
        let mut state = ThemePickerState::new(catalog, "midnight-dark");

        assert_eq!(state.filtered.len(), 14);
        state.push_filter_char('c');
        state.push_filter_char('a');
        state.push_filter_char('t');
        assert!(state.filter_active);
        assert_eq!(state.filtered.len(), 2);
        assert_eq!(state.selected_entry().unwrap().id, "catppuccin-mocha");

        state.push_filter_char('z');
        assert!(state.filtered.is_empty());
        assert!(state.selected_entry().is_none());

        state.pop_filter_char();
        assert_eq!(state.filtered.len(), 2);

        state.clear_filter();
        assert!(!state.filter_active);
        assert!(state.query.is_empty());
        assert_eq!(state.filtered.len(), 14);
        assert_eq!(state.selected_entry().unwrap().id, "midnight-dark");
    }

    #[test]
    fn renders_cleanly_at_120x36_and_80x24_with_user_badge() {
        let mut catalog = builtin_catalog();
        let mut custom = parse_theme_toml(
            "solar-flare",
            "name = \"Solar Flare\"\nbase = \"dracula\"\naccent = \"#ff9900\"\n",
        )
        .unwrap();
        custom.source = ThemeSource::User(std::path::PathBuf::from("/fake/solar-flare.toml"));
        catalog.entries.push(custom);

        let mut state = ThemePickerState::new(catalog, "midnight-dark");
        let tokens = state.selected_entry().unwrap().tokens.clone();

        for (w, h) in [(120u16, 36u16), (80u16, 24u16)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|f| draw_theme_picker(f, f.area(), &state, &tokens))
                .unwrap();
            let rendered = buffer_to_string(&terminal);
            assert!(
                rendered.contains("Theme Picker (15)"),
                "missing title at {w}x{h}"
            );
            assert!(
                rendered.contains("▶ Midnight Dark"),
                "missing active selection at {w}x{h}"
            );
            assert!(
                rendered.contains("Default (Terminal)"),
                "missing default row at {w}x{h}"
            );
            assert!(
                rendered.contains("[Term]"),
                "missing [Term] badge at {w}x{h}"
            );
            assert!(
                rendered.contains("[Dark]"),
                "missing [Dark] badge at {w}x{h}"
            );
            assert!(
                rendered.contains("[Light]"),
                "missing [Light] badge at {w}x{h}"
            );
            assert!(
                rendered.contains("██"),
                "missing color swatch blocks at {w}x{h}"
            );
            assert!(
                rendered.contains("Live Preview"),
                "missing footer hint at {w}x{h}"
            );
            assert!(
                !rendered.contains("/fake/"),
                "must never leak host filesystem paths"
            );
        }

        // Scroll down to custom user theme and verify [User] badge renders cleanly.
        state.page_down(20);
        assert_eq!(state.selected_entry().unwrap().id, "solar-flare");
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| draw_theme_picker(f, f.area(), &state, &builtin::dracula()))
            .unwrap();
        let rendered = buffer_to_string(&terminal);
        assert!(rendered.contains("▶ Solar Flare"));
        assert!(rendered.contains("[User]"));
    }

    #[test]
    fn renders_no_color_and_tiny_viewport_without_panicking() {
        let catalog = builtin_catalog();
        let state = ThemePickerState::new(catalog, "default");
        let mono = builtin::no_color();

        for (w, h) in [(80u16, 24u16), (10u16, 4u16)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|f| draw_theme_picker(f, f.area(), &state, &mono))
                .unwrap();
        }
    }
}
