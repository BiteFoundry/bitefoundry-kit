//! Live-preview interactive Ratatui Theme Picker modal and state controller.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui_core::buffer::{Buffer, CellDiffOption};
use ratatui_core::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui_core::style::{Color, Modifier, Style};
use ratatui_core::terminal::Frame;
use ratatui_core::text::{Line, Span};
use ratatui_widgets::block::Block;
use ratatui_widgets::borders::{BorderType, Borders};
use ratatui_widgets::paragraph::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::builtin::{normalize_theme_id, resolve_builtin_alias};
use crate::loader::{ThemeCatalog, ThemeEntry, ThemeSource};
use crate::tokens::ThemeTokens;

/// Clears `rect` inside `buf` without leaving wide (2-column) CJK or emoji
/// glyphs straddling the left (`rect.x - 1`) or right (`rect.right()`) edges.
///
/// Use this in place of raw `Clear` before rendering modals or popovers over
/// backgrounds that may contain CJK or other double-width Unicode text.
pub fn clear_cjk_safe_area(buf: &mut Buffer, rect: Rect) {
    let area = rect.intersection(buf.area);
    if area.is_empty() {
        return;
    }

    let buf_left = buf.area.x;
    let buf_right = buf.area.right();

    for y in area.y..area.bottom() {
        if area.x > buf_left {
            let left_x = area.x - 1;
            let left_width = UnicodeWidthStr::width(buf[(left_x, y)].symbol());
            if left_width > 1 {
                let cell = &mut buf[(left_x, y)];
                cell.set_symbol(" ");
                cell.set_diff_option(CellDiffOption::None);
            }
        }

        let right_x = area.right();
        if right_x < buf_right {
            let last_inside_width = UnicodeWidthStr::width(buf[(right_x - 1, y)].symbol());
            let right_is_continuation = buf[(right_x, y)].diff_option == CellDiffOption::Skip
                || buf[(right_x, y)].symbol().is_empty();
            if last_inside_width > 1 || right_is_continuation {
                let cell = &mut buf[(right_x, y)];
                cell.set_symbol(" ");
                cell.set_diff_option(CellDiffOption::None);
            }
        }

        for x in area.x..right_x {
            buf[(x, y)].reset();
        }
    }
}

/// Exact rendered screen geometry of the Theme Picker modal for mouse hit-testing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThemePickerLayout {
    /// Outer bounding rectangle of the modal frame (including its border).
    pub modal_area: Rect,
    /// Bounding rectangle of the `/` filter input bar inside the modal.
    pub filter_area: Rect,
    /// Bounding rectangle of the scrollable theme list viewport.
    pub list_area: Rect,
    /// Pairs of `(filtered_idx, row_rect)` for every visible theme row rendered in `list_area`.
    pub row_rects: Vec<(usize, Rect)>,
}

impl ThemePickerLayout {
    /// Returns the `filtered` index of the theme row under `(col, row)`, if any.
    pub fn row_at(&self, col: u16, row: u16) -> Option<usize> {
        let pos = Position::new(col, row);
        self.row_rects
            .iter()
            .find(|(_, rect)| rect.contains(pos))
            .map(|(filtered_idx, _)| *filtered_idx)
    }

    /// Returns `true` if `(col, row)` falls inside the modal bounding box (including its border).
    pub fn is_in_modal(&self, col: u16, row: u16) -> bool {
        self.modal_area.contains(Position::new(col, row))
    }

    /// Returns `true` if `(col, row)` falls inside the filter input bar.
    pub fn is_in_filter(&self, col: u16, row: u16) -> bool {
        self.filter_area.contains(Position::new(col, row))
    }
}

/// Outcome returned by [`ThemePickerState::handle_key`] and [`ThemePickerState::handle_paste`]
/// describing how the host application should react to Theme Picker input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemePickerOutcome {
    /// No state change or ignored event (e.g. `KeyEventKind::Release`, unbound key,
    /// or navigation already clamped at a list boundary).
    None,
    /// Highlighted theme changed — caller should live-preview the given theme ID.
    PreviewChanged(String),
    /// User pressed `Enter` on a highlighted theme — caller should commit, persist,
    /// and close the Theme Picker modal.
    Confirmed(String),
    /// User pressed `Esc` to cancel — caller should revert any live preview to `revert_to`
    /// and close the Theme Picker modal.
    Cancelled {
        /// Original theme ID active when the picker was opened.
        revert_to: String,
    },
    /// Filter query or filter activation state changed without changing the highlighted
    /// theme ID — caller should redraw the picker modal.
    FilterChanged,
}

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

    /// Selects the theme at `filtered_idx` (an index into [`Self::filtered`]) and returns
    /// the newly highlighted entry for immediate live preview, or `None` if out of bounds.
    pub fn select_filtered(&mut self, filtered_idx: usize) -> Option<&ThemeEntry> {
        if filtered_idx >= self.filtered.len() {
            return None;
        }
        self.selected = filtered_idx;
        if self.selected < self.scroll {
            self.scroll = self.selected;
        }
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

    /// Overrides the original theme ID recorded for `Esc` cancel/revert.
    #[must_use]
    pub fn with_original(mut self, original_id: impl Into<String>) -> Self {
        self.original_id = Some(original_id.into());
        self
    }

    /// Returns the theme ID that was active before opening the picker (for `Esc` revert).
    pub fn original_id(&self) -> Option<&str> {
        self.original_id.as_deref()
    }

    /// Returns the original theme ID recorded for `Esc` revert, falling back to [`Self::active_id`].
    pub fn original_theme_id(&self) -> &str {
        self.original_id.as_deref().unwrap_or(&self.active_id)
    }

    /// Returns the original [`ThemeEntry`] matching `original_id`, if still present in the catalog.
    pub fn original_entry(&self) -> Option<&ThemeEntry> {
        let orig = self.original_id.as_deref()?;
        self.entries.iter().find(|e| e.id == orig)
    }

    /// Looks up a theme entry in [`Self::entries`] by its canonical ID.
    pub fn entry_by_id(&self, id: &str) -> Option<&ThemeEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Commits the currently selected entry as `active_id` and returns it.
    pub fn confirm(&mut self) -> Option<&ThemeEntry> {
        let id = self.selected_entry()?.id.clone();
        self.active_id = id;
        self.selected_entry()
    }

    /// Cancels the picker in one step, even with an active filter (where `Esc` in
    /// [`Self::handle_key`] only clears the filter), reverting to [`Self::original_theme_id`].
    #[must_use]
    pub fn cancel(&mut self) -> ThemePickerOutcome {
        self.filter_active = false;
        ThemePickerOutcome::Cancelled {
            revert_to: self.original_theme_id().to_string(),
        }
    }

    /// Processes a single terminal [`KeyEvent`] for the live-preview Theme Picker modal.
    ///
    /// Handles:
    /// - Ignoring `KeyEventKind::Release` duplicate events (Windows crossterm)
    /// - List navigation: `Up`/`Down`, `PageUp`/`PageDown` (8 rows), `Home`/`End`,
    ///   `Tab`/`BackTab`, `Ctrl+N`/`Ctrl+P` (including Korean 2-beolsik `Ctrl+ㅜ`/`Ctrl+ㅔ`),
    ///   and `j`/`k` (including Korean 2-beolsik `ㅓ`/`ㅏ`) when the filter is empty and inactive
    /// - Live filter activation (`/`), printable typing (including Windows AltGr symbols),
    ///   and `Backspace`
    /// - `Enter` to confirm the highlighted theme (returns [`ThemePickerOutcome::Confirmed`],
    ///   or [`ThemePickerOutcome::None`] if no themes match the current filter)
    /// - `Esc` to clear an active/non-empty filter first, or cancel and revert to
    ///   [`Self::original_theme_id`] when the filter is already empty
    #[must_use]
    pub fn handle_key(&mut self, key: KeyEvent) -> ThemePickerOutcome {
        if matches!(key.kind, KeyEventKind::Release) {
            return ThemePickerOutcome::None;
        }

        let has_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let has_alt = key.modifiers.contains(KeyModifiers::ALT);
        let has_meta = key
            .modifiers
            .intersects(KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META);

        if has_meta {
            return ThemePickerOutcome::None;
        }

        match key.code {
            KeyCode::Esc => {
                if self.filter_active || !self.query.is_empty() {
                    let prev_id = self.selected_theme_id();
                    let next_id = self.clear_filter().map(|e| e.id.clone());
                    filter_edit_outcome(prev_id, next_id)
                } else {
                    ThemePickerOutcome::Cancelled {
                        revert_to: self.original_theme_id().to_string(),
                    }
                }
            }
            KeyCode::Enter => match self.confirm() {
                Some(entry) => ThemePickerOutcome::Confirmed(entry.id.clone()),
                None => ThemePickerOutcome::None,
            },
            KeyCode::Up | KeyCode::BackTab => {
                let prev_id = self.selected_theme_id();
                let next_id = self.move_up().map(|e| e.id.clone());
                navigation_outcome(prev_id, next_id)
            }
            KeyCode::Down | KeyCode::Tab => {
                let prev_id = self.selected_theme_id();
                let next_id = self.move_down().map(|e| e.id.clone());
                navigation_outcome(prev_id, next_id)
            }
            KeyCode::PageUp => {
                let prev_id = self.selected_theme_id();
                let next_id = self.page_up(8).map(|e| e.id.clone());
                navigation_outcome(prev_id, next_id)
            }
            KeyCode::PageDown => {
                let prev_id = self.selected_theme_id();
                let next_id = self.page_down(8).map(|e| e.id.clone());
                navigation_outcome(prev_id, next_id)
            }
            KeyCode::Home => {
                let prev_id = self.selected_theme_id();
                let next_id = self.select_filtered(0).map(|e| e.id.clone());
                navigation_outcome(prev_id, next_id)
            }
            KeyCode::End => {
                let prev_id = self.selected_theme_id();
                let next_id = self
                    .filtered
                    .len()
                    .checked_sub(1)
                    .and_then(|last| self.select_filtered(last))
                    .map(|e| e.id.clone());
                navigation_outcome(prev_id, next_id)
            }
            KeyCode::Backspace => {
                if !self.query.is_empty() {
                    let prev_id = self.selected_theme_id();
                    let next_id = self.pop_filter_char().map(|e| e.id.clone());
                    filter_edit_outcome(prev_id, next_id)
                } else if self.filter_active {
                    self.filter_active = false;
                    ThemePickerOutcome::FilterChanged
                } else {
                    ThemePickerOutcome::None
                }
            }
            KeyCode::Char(ch) if has_ctrl && !has_alt => match normalize_nav_jamo(ch) {
                'n' | 'N' => {
                    let prev_id = self.selected_theme_id();
                    let next_id = self.move_down().map(|e| e.id.clone());
                    navigation_outcome(prev_id, next_id)
                }
                'p' | 'P' => {
                    let prev_id = self.selected_theme_id();
                    let next_id = self.move_up().map(|e| e.id.clone());
                    navigation_outcome(prev_id, next_id)
                }
                _ => ThemePickerOutcome::None,
            },
            KeyCode::Char(ch) => {
                if ch.is_control() {
                    return ThemePickerOutcome::None;
                }
                let is_printable = match (has_ctrl, has_alt) {
                    (false, false) => true,
                    (true, true) => !ch.is_alphanumeric() && !ch.is_whitespace(),
                    _ => false,
                };
                if !is_printable {
                    return ThemePickerOutcome::None;
                }

                // When the filter is empty & inactive, support `/` to focus the filter
                // bar and `j`/`k` (plus Korean 2-beolsik `ㅓ`/`ㅏ`) for list navigation.
                if !self.filter_active && self.query.is_empty() && !has_ctrl && !has_alt {
                    match ch {
                        '/' => {
                            self.filter_active = true;
                            return ThemePickerOutcome::FilterChanged;
                        }
                        'j' | 'ㅓ' => {
                            let prev_id = self.selected_theme_id();
                            let next_id = self.move_down().map(|e| e.id.clone());
                            return navigation_outcome(prev_id, next_id);
                        }
                        'k' | 'ㅏ' => {
                            let prev_id = self.selected_theme_id();
                            let next_id = self.move_up().map(|e| e.id.clone());
                            return navigation_outcome(prev_id, next_id);
                        }
                        _ => {}
                    }
                }

                let prev_id = self.selected_theme_id();
                let next_id = self.push_filter_char(ch).map(|e| e.id.clone());
                filter_edit_outcome(prev_id, next_id)
            }
            _ => ThemePickerOutcome::None,
        }
    }

    /// Appends pasted text (excluding control characters) into the live filter query.
    #[must_use]
    pub fn handle_paste(&mut self, text: &str) -> ThemePickerOutcome {
        let prev_id = self.selected_theme_id();
        let mut pushed = false;
        for ch in text.chars().filter(|c| !c.is_control()) {
            self.push_filter_char(ch);
            pushed = true;
        }
        if !pushed {
            return ThemePickerOutcome::None;
        }
        let next_id = self.selected_theme_id();
        filter_edit_outcome(prev_id, next_id)
    }

    fn selected_theme_id(&self) -> Option<String> {
        self.selected_entry().map(|e| e.id.clone())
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

fn navigation_outcome(prev_id: Option<String>, next_id: Option<String>) -> ThemePickerOutcome {
    match next_id {
        Some(id) if prev_id.as_deref() != Some(id.as_str()) => {
            ThemePickerOutcome::PreviewChanged(id)
        }
        _ => ThemePickerOutcome::None,
    }
}

fn filter_edit_outcome(prev_id: Option<String>, next_id: Option<String>) -> ThemePickerOutcome {
    match next_id {
        Some(id) if prev_id.as_deref() != Some(id.as_str()) => {
            ThemePickerOutcome::PreviewChanged(id)
        }
        _ => ThemePickerOutcome::FilterChanged,
    }
}

const fn normalize_nav_jamo(ch: char) -> char {
    match ch {
        'ㅓ' => 'j',
        'ㅏ' => 'k',
        'ㅜ' => 'n',
        'ㅔ' => 'p',
        'ㅖ' => 'P',
        other => other,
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

/// Renders the centered, live-preview Theme Picker modal into `frame` and returns its exact
/// rendered geometry ([`ThemePickerLayout`]) for mouse hit-testing.
///
/// Responsive from compact `80x24` terminals up to wide `120x36+` screens, with deterministic
/// output (no timestamps or filesystem paths) suitable for `insta` snapshot testing.
///
/// When `hovered_filtered` is `Some(idx)` and `idx != state.selected`, a subtle hover highlight
/// is applied to that row. When `hovered_filtered` is `None`, the rendered frame is byte-for-byte
/// identical to [`draw_theme_picker`].
pub fn draw_theme_picker_layout(
    frame: &mut Frame,
    area: Rect,
    state: &mut ThemePickerState,
    tokens: &ThemeTokens,
    hovered_filtered: Option<usize>,
) -> ThemePickerLayout {
    draw_theme_picker_layout_with_confirm_label(
        frame,
        area,
        state,
        tokens,
        hovered_filtered,
        "Save",
    )
}

/// Renders the picker with the caller's confirmation action in the footer.
pub fn draw_theme_picker_layout_with_confirm_label(
    frame: &mut Frame,
    area: Rect,
    state: &mut ThemePickerState,
    tokens: &ThemeTokens,
    hovered_filtered: Option<usize>,
    confirm_label: &str,
) -> ThemePickerLayout {
    let (layout, effective_scroll) =
        draw_theme_picker_inner(frame, area, state, tokens, hovered_filtered, confirm_label);
    state.scroll = effective_scroll;
    layout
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
    let _ = draw_theme_picker_inner(frame, area, state, tokens, None, "Save");
}

fn draw_theme_picker_inner(
    frame: &mut Frame,
    area: Rect,
    state: &ThemePickerState,
    tokens: &ThemeTokens,
    hovered_filtered: Option<usize>,
    confirm_label: &str,
) -> (ThemePickerLayout, usize) {
    if area.width < 12 || area.height < 6 {
        return (ThemePickerLayout::default(), state.scroll);
    }

    let modal_w = area.width.saturating_sub(4).clamp(36.min(area.width), 66);
    let modal_h = area.height.saturating_sub(2).clamp(10.min(area.height), 22);
    let modal_x = area.x + area.width.saturating_sub(modal_w) / 2;
    let modal_y = area.y + area.height.saturating_sub(modal_h) / 2;
    let modal = Rect::new(modal_x, modal_y, modal_w, modal_h);

    let tonal = tokens.supports_tonal_surfaces();
    if let Some((dim_fg, dim_bg)) = tokens.scrim_colors() {
        let buf = frame.buffer_mut();
        let scrim_area = area.intersection(buf.area);
        for y in scrim_area.y..scrim_area.bottom() {
            for x in scrim_area.x..scrim_area.right() {
                buf[(x, y)].set_fg(dim_fg).set_bg(dim_bg);
            }
        }
    }

    clear_cjk_safe_area(frame.buffer_mut(), modal);

    let bg = if tonal {
        tokens.elevated_surface_bg()
    } else if tokens.no_color {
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

    let title = format!("Theme Picker ({})", state.filtered.len());
    let inner = if tonal {
        let buf = frame.buffer_mut();
        for y in modal.y..modal.bottom() {
            for x in modal.x..modal.right() {
                buf[(x, y)].set_symbol(" ").set_style(modal_style);
            }
        }
        buf[(modal.x, modal.y)]
            .set_symbol("▎")
            .set_style(Style::default().fg(tokens.accent).bg(bg));
        let title_style = Style::default()
            .fg(tokens.fg_primary)
            .bg(bg)
            .add_modifier(Modifier::BOLD);
        let esc_label = "Esc";
        let esc_w = u16::try_from(esc_label.len()).unwrap_or(3);
        let title_x = modal.x.saturating_add(2);
        let max_title_w = usize::from(modal.width.saturating_sub(esc_w + 5));
        if max_title_w > 0 {
            let clipped = fit_title(&title, max_title_w);
            buf.set_stringn(title_x, modal.y, &clipped, max_title_w, title_style);
        }
        if modal.width > esc_w + 4 {
            let esc_x = modal.right().saturating_sub(esc_w + 2);
            buf.set_stringn(
                esc_x,
                modal.y,
                esc_label,
                usize::from(esc_w),
                Style::default().fg(tokens.fg_muted).bg(bg),
            );
        }
        Rect::new(
            modal.x.saturating_add(1),
            modal.y.saturating_add(1),
            modal.width.saturating_sub(2),
            modal.height.saturating_sub(2),
        )
    } else {
        let bordered_title = format!(" {title} ");
        let block = Block::default()
            .title(Span::styled(bordered_title, tokens.title_style(true)))
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(tokens.border_style(true))
            .style(modal_style);
        let inner = block.inner(modal);
        frame.render_widget(block, modal);
        inner
    };

    if inner.width == 0 || inner.height < 3 {
        return (
            ThemePickerLayout {
                modal_area: modal,
                ..ThemePickerLayout::default()
            },
            state.scroll,
        );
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
    let (row_rects, effective_scroll) = render_theme_list(
        frame,
        chunks[1],
        state,
        tokens,
        modal_style,
        hovered_filtered,
    );
    render_footer(frame, chunks[2], tokens, modal_style, confirm_label);

    (
        ThemePickerLayout {
            modal_area: modal,
            filter_area: chunks[0],
            list_area: chunks[1],
            row_rects,
        },
        effective_scroll,
    )
}

fn hover_row_style(tokens: &ThemeTokens, base_style: Style) -> Style {
    if tokens.no_color || tokens.ansi16_only {
        return base_style.add_modifier(Modifier::UNDERLINED);
    }
    let hover_bg =
        if tokens.bg_elevated != Color::Reset && base_style.bg != Some(tokens.bg_elevated) {
            tokens.bg_elevated
        } else if tokens.bg_selected != Color::Reset && base_style.bg != Some(tokens.bg_selected) {
            tokens.bg_selected
        } else if tokens.bg_card != Color::Reset && base_style.bg != Some(tokens.bg_card) {
            tokens.bg_card
        } else {
            return base_style.add_modifier(Modifier::UNDERLINED);
        };
    base_style.bg(hover_bg)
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
    hovered_filtered: Option<usize>,
) -> (Vec<(usize, Rect)>, usize) {
    let visible_rows = area.height as usize;
    if visible_rows == 0 {
        return (Vec::new(), state.scroll);
    }

    if state.filtered.is_empty() {
        let msg = format!("  No themes matching {:?}", state.query);
        let line = Line::from(Span::styled(msg, tokens.muted_style()));
        frame.render_widget(Paragraph::new(line).style(base_style), area);
        return (Vec::new(), 0);
    }

    let mut scroll = state.scroll.min(state.filtered.len().saturating_sub(1));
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

    let mut row_rects = Vec::with_capacity(visible_rows);
    let mut lines = Vec::with_capacity(visible_rows);
    for (row_offset, &entry_idx) in state
        .filtered
        .iter()
        .skip(scroll)
        .take(visible_rows)
        .enumerate()
    {
        let filtered_pos = scroll + row_offset;
        let row_rect = Rect::new(
            area.x,
            area.y.saturating_add(row_offset as u16),
            area.width,
            1,
        );
        row_rects.push((filtered_pos, row_rect));

        let is_selected = filtered_pos == state.selected;
        let is_hovered = !is_selected && hovered_filtered == Some(filtered_pos);
        let entry = &state.entries[entry_idx];
        let is_active = entry.id == state.active_id;

        let row_style = if is_selected {
            tokens.nav_selection_style()
        } else if is_hovered {
            hover_row_style(tokens, base_style)
        } else {
            base_style
        };

        let marker = if is_selected {
            if tokens.supports_tonal_surfaces() {
                "▎ "
            } else {
                "▶ "
            }
        } else if is_active {
            "• "
        } else {
            "  "
        };
        let marker_style = if is_selected {
            if tokens.supports_tonal_surfaces() {
                row_style.fg(tokens.accent)
            } else {
                row_style
            }
        } else if is_active {
            tokens.accent_style()
        } else {
            tokens.muted_style()
        };

        let label_text = fit_label(&entry.label, label_width);
        let label_style = if is_selected {
            row_style
        } else if is_active {
            row_style.add_modifier(Modifier::BOLD)
        } else {
            row_style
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
                let inherit_style = row_style.fg(tokens.fg_muted);
                spans.push(Span::styled("░░", inherit_style));
            } else {
                let chip_style = row_style.fg(swatch);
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
    (row_rects, scroll)
}

fn render_footer(
    frame: &mut Frame,
    area: Rect,
    tokens: &ThemeTokens,
    base_style: Style,
    confirm_label: &str,
) {
    let hint = if area.width >= 54 {
        format!(" ↑/↓ Live Preview · Enter {confirm_label} · / Filter · Esc Revert")
    } else {
        format!(" ↑/↓ Preview · Enter {confirm_label} · / Filter · Esc")
    };
    let hint = if hint.chars().count() > usize::from(area.width) {
        hint.trim_start()
    } else {
        &hint
    };
    let line = Line::from(Span::styled(hint, tokens.muted_style()));
    frame.render_widget(Paragraph::new(line).style(base_style), area);
}

fn fit_title(title: &str, max_chars: usize) -> String {
    let count = title.chars().count();
    if count <= max_chars {
        title.to_string()
    } else if max_chars <= 1 {
        "…".to_string()
    } else {
        let truncated: String = title.chars().take(max_chars - 1).collect();
        format!("{truncated}…")
    }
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
    use ratatui_core::backend::TestBackend;
    use ratatui_core::terminal::Terminal;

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

        assert_eq!(state.filtered.len(), 16);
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
        assert_eq!(state.filtered.len(), 16);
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
                rendered.contains("Theme Picker (17)"),
                "missing title at {w}x{h}"
            );
            assert!(
                rendered.contains("▎ Midnight Dark"),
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
        assert!(rendered.contains("▎ Solar Flare"));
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

    #[test]
    fn apply_label_in_compact_and_wide_picker() {
        for width in [50, 60, 100] {
            let mut state = ThemePickerState::new(builtin_catalog(), "midnight-dark");
            let mut term = Terminal::new(TestBackend::new(width, 24)).unwrap();
            term.draw(|frame| {
                draw_theme_picker_layout_with_confirm_label(
                    frame,
                    frame.area(),
                    &mut state,
                    &builtin::midnight_dark(),
                    None,
                    "Apply",
                );
            })
            .unwrap();
            let text: String = term
                .backend()
                .buffer()
                .content
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(text.contains("Enter Apply"));
            assert!(!text.contains("Save"));
            if width >= 60 {
                assert!(text.contains("Esc Revert"));
            }
        }
    }
    #[test]
    fn draw_theme_picker_layout_records_exact_hit_rects_and_scrolled_indices() {
        let catalog = builtin_catalog();
        let mut state = ThemePickerState::new(catalog, "midnight-dark");
        let tokens = builtin::midnight_dark();

        let backend = TestBackend::new(100, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut layout = ThemePickerLayout::default();
        terminal
            .draw(|f| {
                layout = draw_theme_picker_layout(f, f.area(), &mut state, &tokens, None);
            })
            .unwrap();

        // Modal is centered inside 100x24: w=66, h=22, x=17, y=1
        assert_eq!(layout.modal_area, Rect::new(17, 1, 66, 22));
        assert_eq!(layout.filter_area, Rect::new(18, 2, 64, 1));
        assert_eq!(layout.list_area, Rect::new(18, 3, 64, 18));
        assert_eq!(layout.row_rects.len(), 16);

        // Modal & filter boundary checks
        assert!(layout.is_in_modal(17, 1));
        assert!(layout.is_in_modal(82, 22));
        assert!(!layout.is_in_modal(16, 1));
        assert!(!layout.is_in_modal(83, 22));
        assert!(!layout.is_in_modal(0, 0));

        assert!(layout.is_in_filter(18, 2));
        assert!(layout.is_in_filter(81, 2));
        assert!(!layout.is_in_filter(18, 3));
        assert!(!layout.is_in_filter(17, 2));

        // Verify each row_rect matches the rendered label on that screen row
        let buf = terminal.backend().buffer();
        for (expected_idx, (filtered_idx, rect)) in layout.row_rects.iter().enumerate() {
            assert_eq!(*filtered_idx, expected_idx);
            assert_eq!(rect.x, layout.list_area.x);
            assert_eq!(rect.width, layout.list_area.width);
            assert_eq!(rect.height, 1);
            assert_eq!(layout.row_at(rect.x, rect.y), Some(expected_idx));
            assert_eq!(
                layout.row_at(rect.x + rect.width - 1, rect.y),
                Some(expected_idx)
            );

            let row_text: String = (rect.x..rect.x + rect.width)
                .map(|x| buf[(x, rect.y)].symbol())
                .collect();
            let entry = &state.entries[state.filtered[expected_idx]];
            assert!(
                row_text.contains(&entry.label[..entry.label.len().min(10)]),
                "row {expected_idx} at y={} expected {:?}, got {row_text:?}",
                rect.y,
                entry.label
            );
        }

        // Points outside rows return None
        assert_eq!(
            layout.row_at(layout.filter_area.x, layout.filter_area.y),
            None
        );
        assert_eq!(layout.row_at(0, 0), None);

        // Compact height forces scrolling; verify scrolled filtered_idx mapping & state.scroll sync
        state.page_down(20);
        let compact_backend = TestBackend::new(80, 12);
        let mut compact_term = Terminal::new(compact_backend).unwrap();
        let mut compact_layout = ThemePickerLayout::default();
        compact_term
            .draw(|f| {
                compact_layout = draw_theme_picker_layout(f, f.area(), &mut state, &tokens, None);
            })
            .unwrap();
        assert!(state.scroll > 0);
        assert_eq!(compact_layout.row_rects.first().unwrap().0, state.scroll);
        assert_eq!(
            compact_layout.row_rects.last().unwrap().0,
            state.filtered.len() - 1
        );
        let last_rect = compact_layout.row_rects.last().unwrap().1;
        assert_eq!(
            compact_layout.row_at(last_rect.x + 2, last_rect.y),
            Some(state.filtered.len() - 1)
        );

        // Tiny viewport returns empty default layout
        let tiny_backend = TestBackend::new(10, 4);
        let mut tiny_term = Terminal::new(tiny_backend).unwrap();
        let mut tiny_layout = ThemePickerLayout::default();
        tiny_term
            .draw(|f| {
                tiny_layout = draw_theme_picker_layout(f, f.area(), &mut state, &tokens, None);
            })
            .unwrap();
        assert_eq!(tiny_layout, ThemePickerLayout::default());
        assert!(!tiny_layout.is_in_modal(0, 0));
        assert_eq!(tiny_layout.row_at(0, 0), None);
    }

    #[test]
    fn draw_theme_picker_layout_without_hover_is_byte_identical_to_draw_theme_picker() {
        let catalog = builtin_catalog();
        let tokens_list = [
            builtin::midnight_dark(),
            builtin::daylight_light(),
            builtin::terminal_default(),
            builtin::no_color(),
        ];

        for tokens in &tokens_list {
            for (w, h) in [(120u16, 36u16), (80u16, 24u16), (50u16, 14u16)] {
                let state_legacy = ThemePickerState::new(catalog.clone(), "tokyo-night");
                let mut state_layout = state_legacy.clone();

                let mut term_a = Terminal::new(TestBackend::new(w, h)).unwrap();
                term_a
                    .draw(|f| draw_theme_picker(f, f.area(), &state_legacy, tokens))
                    .unwrap();

                let mut term_b = Terminal::new(TestBackend::new(w, h)).unwrap();
                term_b
                    .draw(|f| {
                        let _ =
                            draw_theme_picker_layout(f, f.area(), &mut state_layout, tokens, None);
                    })
                    .unwrap();

                assert_eq!(
                    term_a.backend().buffer(),
                    term_b.backend().buffer(),
                    "buffer mismatch at {w}x{h} (is_light={}, no_color={})",
                    tokens.is_light,
                    tokens.no_color
                );
            }
        }
    }

    #[test]
    fn draw_theme_picker_layout_applies_hover_only_to_unselected_hovered_row() {
        let catalog = builtin_catalog();
        let tokens = builtin::midnight_dark();
        let mut state_base = ThemePickerState::new(catalog.clone(), "midnight-dark");
        let mut state_hover = state_base.clone();
        let mut state_hover_selected = state_base.clone();

        let selected_idx = state_base.selected;
        let hovered_idx = selected_idx + 2;

        let mut term_base = Terminal::new(TestBackend::new(100, 24)).unwrap();
        let mut layout_base = ThemePickerLayout::default();
        term_base
            .draw(|f| {
                layout_base = draw_theme_picker_layout(f, f.area(), &mut state_base, &tokens, None);
            })
            .unwrap();

        let mut term_hover = Terminal::new(TestBackend::new(100, 24)).unwrap();
        term_hover
            .draw(|f| {
                let _ = draw_theme_picker_layout(
                    f,
                    f.area(),
                    &mut state_hover,
                    &tokens,
                    Some(hovered_idx),
                );
            })
            .unwrap();

        // Hovering the already-selected row produces an identical frame to no hover.
        let mut term_hover_sel = Terminal::new(TestBackend::new(100, 24)).unwrap();
        term_hover_sel
            .draw(|f| {
                let _ = draw_theme_picker_layout(
                    f,
                    f.area(),
                    &mut state_hover_selected,
                    &tokens,
                    Some(selected_idx),
                );
            })
            .unwrap();
        assert_eq!(
            term_base.backend().buffer(),
            term_hover_sel.backend().buffer()
        );

        // Hovering an unselected row changes that row's background without altering other rows.
        let (_, hovered_rect) = layout_base
            .row_rects
            .iter()
            .find(|(idx, _)| *idx == hovered_idx)
            .copied()
            .unwrap();
        let (_, other_rect) = layout_base
            .row_rects
            .iter()
            .find(|(idx, _)| *idx == selected_idx + 1)
            .copied()
            .unwrap();

        let base_buf = term_base.backend().buffer();
        let hover_buf = term_hover.backend().buffer();

        assert_ne!(
            hover_buf[(hovered_rect.x + 2, hovered_rect.y)].bg,
            base_buf[(hovered_rect.x + 2, hovered_rect.y)].bg,
            "hovered row should receive a distinct subtle hover background"
        );
        assert_eq!(
            hover_buf[(other_rect.x + 2, other_rect.y)].bg,
            base_buf[(other_rect.x + 2, other_rect.y)].bg,
            "non-hovered rows must remain unchanged"
        );
    }

    #[test]
    fn select_filtered_updates_selection_scroll_and_validates_bounds() {
        let catalog = builtin_catalog();
        let mut state = ThemePickerState::new(catalog, "midnight-dark");
        state.scroll = 5;

        // Valid index below current scroll pulls scroll up and returns entry for live preview.
        let entry = state.select_filtered(2).unwrap();
        assert_eq!(entry.id, "obsidian-dark");
        assert_eq!(state.selected, 2);
        assert_eq!(state.scroll, 2);

        // Out-of-bounds returns None without mutating selected.
        assert!(state.select_filtered(16).is_none());
        assert!(state.select_filtered(999).is_none());
        assert_eq!(state.selected, 2);

        // Filtered subset validates against filtered.len(), not entries.len().
        for ch in "cat".chars() {
            state.push_filter_char(ch);
        }
        assert_eq!(state.filtered.len(), 2);
        let second = state.select_filtered(1).unwrap();
        assert_eq!(second.id, "catppuccin-latte");
        assert_eq!(state.selected, 1);
        assert!(state.select_filtered(2).is_none());
        assert_eq!(state.selected, 1);

        // Empty filtered list always returns None.
        state.push_filter_char('z');
        assert!(state.filtered.is_empty());
        assert!(state.select_filtered(0).is_none());
    }

    #[test]
    fn renders_editorial_dark_and_light_presets_cleanly_in_picker() {
        let catalog = builtin_catalog();
        for (id, label, badge, tokens) in [
            (
                "editorial-dark",
                "Editorial Dark",
                "[Dark]",
                builtin::editorial_dark(),
            ),
            (
                "editorial-light",
                "Editorial Light",
                "[Light]",
                builtin::editorial_light(),
            ),
        ] {
            let mut state = ThemePickerState::new(catalog.clone(), id);
            for ch in "editorial".chars() {
                state.push_filter_char(ch);
            }
            assert_eq!(state.filtered.len(), 2);
            assert_eq!(state.selected_entry().unwrap().id, id);

            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            terminal
                .draw(|f| draw_theme_picker(f, f.area(), &state, &tokens))
                .unwrap();
            let rendered = buffer_to_string(&terminal);
            assert!(rendered.contains(&format!("▎ {label}")));
            assert!(rendered.contains(badge));
            assert!(rendered.contains("░░"));
            assert!(rendered.contains("██"));
        }
    }

    #[test]
    fn clear_cjk_safe_area_scrubs_straddling_wide_glyphs_and_continuations() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 3));
        // 10 Hangul characters = 20 columns:
        // cols 0-1:한, 2-3:글, 4-5:테, 6-7:스, 8-9:트, 10-11:데, 12-13:이, 14-15:터, 16-17:모, 18-19:달
        buf.set_string(0, 1, "한글테스트데이터모달", Style::default());

        // Clear odd-aligned rect covering cols 3..13:
        // - left edge slices "글" at col 2 (straddling col 3)
        // - right edge slices "이" at col 12 (continuation at col 13)
        clear_cjk_safe_area(&mut buf, Rect::new(3, 1, 10, 1));

        // Col 0-1 ("한") stays intact
        assert_eq!(buf[(0, 1)].symbol(), "한");
        // Col 2 (straddling "글") was scrubbed to a single space
        assert_eq!(buf[(2, 1)].symbol(), " ");
        assert_ne!(buf[(2, 1)].diff_option, CellDiffOption::Skip);
        // Cols 3..13 inside cleared rect are cleanly reset spaces
        for x in 3..13 {
            assert_eq!(buf[(x, 1)].symbol(), " ");
            assert_ne!(buf[(x, 1)].diff_option, CellDiffOption::Skip);
        }
        // Col 13 (orphaned continuation of "이") was scrubbed to a clean space
        assert_eq!(buf[(13, 1)].symbol(), " ");
        assert_ne!(buf[(13, 1)].diff_option, CellDiffOption::Skip);
        // Col 14-19 ("터모달") stay intact
        assert_eq!(buf[(14, 1)].symbol(), "터");
        assert_eq!(buf[(16, 1)].symbol(), "모");
        assert_eq!(buf[(18, 1)].symbol(), "달");
    }

    #[test]
    fn picker_modal_renders_cleanly_over_cjk_background_without_straddling_glyphs() {
        let catalog = builtin_catalog();
        let mut state = ThemePickerState::new(catalog, "editorial-dark");
        let tokens = builtin::editorial_dark();

        // Width 81 -> modal_w = 66 -> modal_x = (81 - 66) / 2 = 7 (odd!),
        // modal_right = 73 (odd!), so even-aligned CJK background straddles BOTH edges.
        let mut terminal = Terminal::new(TestBackend::new(81, 24)).unwrap();
        let mut layout = ThemePickerLayout::default();
        terminal
            .draw(|f| {
                let bg_line = "한글문서제목미리보기".repeat(4);
                let bg_lines: Vec<Line<'_>> =
                    (0..24).map(|_| Line::from(bg_line.clone())).collect();
                f.render_widget(Paragraph::new(bg_lines), f.area());
                layout = draw_theme_picker_layout(f, f.area(), &mut state, &tokens, None);
            })
            .unwrap();

        let buf = terminal.backend().buffer();
        let modal = layout.modal_area;
        assert_eq!(modal.x % 2, 1, "expected odd modal.x to test left straddle");
        assert_eq!(
            modal.right() % 2,
            1,
            "expected odd modal.right() to test right straddle"
        );

        for y in modal.y..modal.bottom() {
            // Cell immediately left of modal must never hold a 2-column wide glyph
            let left_sym = buf[(modal.x - 1, y)].symbol();
            assert!(
                UnicodeWidthStr::width(left_sym) <= 1,
                "straddling wide glyph {left_sym:?} left at ({}, {y})",
                modal.x - 1
            );
            // Cell immediately right of modal must not be an orphaned continuation
            let right_cell = &buf[(modal.right(), y)];
            assert!(
                right_cell.diff_option != CellDiffOption::Skip && !right_cell.symbol().is_empty(),
                "orphaned continuation cell left at ({}, {y})",
                modal.right()
            );
        }
        assert_eq!(buf[(modal.x, modal.y)].symbol(), "▎");
        assert_eq!(buf[(modal.right() - 1, modal.y)].symbol(), " ");
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn key_mod(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn cancel_reverts_in_one_step_while_esc_clears_the_filter_first() {
        let mut state = ThemePickerState::new(builtin_catalog(), "midnight-dark");
        state.push_filter_char('c');
        let _ = state.move_down();
        let mut esc = state.clone();
        assert!(!matches!(
            esc.handle_key(key(KeyCode::Esc)),
            ThemePickerOutcome::Cancelled { .. }
        ));
        assert_eq!(
            esc.handle_key(key(KeyCode::Esc)),
            ThemePickerOutcome::Cancelled {
                revert_to: "midnight-dark".to_string()
            }
        );

        assert_eq!(
            state.cancel(),
            ThemePickerOutcome::Cancelled {
                revert_to: "midnight-dark".to_string()
            }
        );
        assert!(!state.filter_active);
    }

    #[test]
    fn handle_key_ignores_release_events_and_accepts_repeat() {
        let mut state = ThemePickerState::new(builtin_catalog(), "midnight-dark");

        for release_code in [
            KeyCode::Down,
            KeyCode::Up,
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Char('d'),
            KeyCode::Backspace,
        ] {
            let ev =
                KeyEvent::new_with_kind(release_code, KeyModifiers::NONE, KeyEventKind::Release);
            assert_eq!(state.handle_key(ev), ThemePickerOutcome::None);
        }
        assert_eq!(state.selected_entry().unwrap().id, "midnight-dark");
        assert!(state.query.is_empty());
        assert!(!state.filter_active);

        let repeat_down =
            KeyEvent::new_with_kind(KeyCode::Down, KeyModifiers::NONE, KeyEventKind::Repeat);
        assert_eq!(
            state.handle_key(repeat_down),
            ThemePickerOutcome::PreviewChanged("obsidian-dark".to_string())
        );
    }

    #[test]
    fn handle_key_navigation_emits_live_preview_and_clamps_at_bounds() {
        let mut state = ThemePickerState::new(builtin_catalog(), "midnight-dark");
        let last_id = state.entries.last().unwrap().id.clone();

        // Down / Up
        assert_eq!(
            state.handle_key(key(KeyCode::Down)),
            ThemePickerOutcome::PreviewChanged("obsidian-dark".to_string())
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Up)),
            ThemePickerOutcome::PreviewChanged("midnight-dark".to_string())
        );

        // Ctrl+N / Ctrl+P
        assert_eq!(
            state.handle_key(key_mod(KeyCode::Char('n'), KeyModifiers::CONTROL)),
            ThemePickerOutcome::PreviewChanged("obsidian-dark".to_string())
        );
        assert_eq!(
            state.handle_key(key_mod(KeyCode::Char('p'), KeyModifiers::CONTROL)),
            ThemePickerOutcome::PreviewChanged("midnight-dark".to_string())
        );

        // Tab / BackTab
        assert_eq!(
            state.handle_key(key(KeyCode::Tab)),
            ThemePickerOutcome::PreviewChanged("obsidian-dark".to_string())
        );
        assert_eq!(
            state.handle_key(key(KeyCode::BackTab)),
            ThemePickerOutcome::PreviewChanged("midnight-dark".to_string())
        );

        // Home clamps at index 0; repeating Home/Up/PageUp at index 0 yields None
        assert_eq!(
            state.handle_key(key(KeyCode::Home)),
            ThemePickerOutcome::PreviewChanged("default".to_string())
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Home)),
            ThemePickerOutcome::None
        );
        assert_eq!(state.handle_key(key(KeyCode::Up)), ThemePickerOutcome::None);
        assert_eq!(
            state.handle_key(key(KeyCode::PageUp)),
            ThemePickerOutcome::None
        );

        // PageDown jumps 8 rows; PageUp jumps back to 0
        assert_eq!(
            state.handle_key(key(KeyCode::PageDown)),
            ThemePickerOutcome::PreviewChanged(state.entries[8].id.clone())
        );
        assert_eq!(
            state.handle_key(key(KeyCode::PageUp)),
            ThemePickerOutcome::PreviewChanged("default".to_string())
        );

        // End jumps to last theme; repeating End/Down/PageDown yields None
        assert_eq!(
            state.handle_key(key(KeyCode::End)),
            ThemePickerOutcome::PreviewChanged(last_id)
        );
        assert_eq!(
            state.handle_key(key(KeyCode::End)),
            ThemePickerOutcome::None
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Down)),
            ThemePickerOutcome::None
        );
        assert_eq!(
            state.handle_key(key(KeyCode::PageDown)),
            ThemePickerOutcome::None
        );
    }

    #[test]
    fn handle_key_supports_vim_and_korean_2beolsik_navigation_when_filter_empty() {
        let mut state = ThemePickerState::new(builtin_catalog(), "midnight-dark");

        // ASCII j / k when filter is empty
        assert_eq!(
            state.handle_key(key(KeyCode::Char('j'))),
            ThemePickerOutcome::PreviewChanged("obsidian-dark".to_string())
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Char('k'))),
            ThemePickerOutcome::PreviewChanged("midnight-dark".to_string())
        );

        // Korean 2-beolsik ㅓ (j) / ㅏ (k) when filter is empty
        assert_eq!(
            state.handle_key(key(KeyCode::Char('ㅓ'))),
            ThemePickerOutcome::PreviewChanged("obsidian-dark".to_string())
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Char('ㅏ'))),
            ThemePickerOutcome::PreviewChanged("midnight-dark".to_string())
        );

        // Korean 2-beolsik Ctrl+ㅜ (Ctrl+n) / Ctrl+ㅔ (Ctrl+p)
        assert_eq!(
            state.handle_key(key_mod(KeyCode::Char('ㅜ'), KeyModifiers::CONTROL)),
            ThemePickerOutcome::PreviewChanged("obsidian-dark".to_string())
        );
        assert_eq!(
            state.handle_key(key_mod(KeyCode::Char('ㅔ'), KeyModifiers::CONTROL)),
            ThemePickerOutcome::PreviewChanged("midnight-dark".to_string())
        );

        // Once typing a filter ("dark"), 'k' is appended to query rather than moving up!
        for ch in ['d', 'a', 'r', 'k'] {
            let _ = state.handle_key(key(KeyCode::Char(ch)));
        }
        assert_eq!(state.query, "dark");
        assert!(state.filter_active);

        // Even while filter is active, Ctrl+N / Ctrl+P / Ctrl+ㅜ / Ctrl+ㅔ still navigate!
        let before = state.selected_entry().unwrap().id.clone();
        let next = state.handle_key(key_mod(KeyCode::Char('ㅜ'), KeyModifiers::CONTROL));
        assert!(matches!(next, ThemePickerOutcome::PreviewChanged(ref id) if id != &before));
        let back = state.handle_key(key_mod(KeyCode::Char('ㅔ'), KeyModifiers::CONTROL));
        assert_eq!(back, ThemePickerOutcome::PreviewChanged(before));

        // Pressing `/` activates filter so immediate `k` filters instead of navigating
        let mut state2 = ThemePickerState::new(builtin_catalog(), "midnight-dark");
        assert_eq!(
            state2.handle_key(key(KeyCode::Char('/'))),
            ThemePickerOutcome::FilterChanged
        );
        assert!(state2.filter_active);
        let outcome = state2.handle_key(key(KeyCode::Char('k')));
        assert_eq!(state2.query, "k");
        assert_eq!(outcome, ThemePickerOutcome::FilterChanged);
    }

    #[test]
    fn handle_key_filter_typing_backspace_paste_and_modifier_filtering() {
        let mut state = ThemePickerState::new(builtin_catalog(), "midnight-dark");

        // Backspace on empty inactive filter is a no-op
        assert_eq!(
            state.handle_key(key(KeyCode::Backspace)),
            ThemePickerOutcome::None
        );

        // `/` activates filter bar, immediate Backspace deactivates it
        assert_eq!(
            state.handle_key(key(KeyCode::Char('/'))),
            ThemePickerOutcome::FilterChanged
        );
        assert!(state.filter_active);
        assert_eq!(
            state.handle_key(key(KeyCode::Backspace)),
            ThemePickerOutcome::FilterChanged
        );
        assert!(!state.filter_active);

        // Typing 'm' keeps "midnight-dark" selected -> FilterChanged
        assert_eq!(
            state.handle_key(key(KeyCode::Char('m'))),
            ThemePickerOutcome::FilterChanged
        );
        assert_eq!(state.query, "m");
        assert_eq!(state.selected_entry().unwrap().id, "midnight-dark");

        // Backspace clears 'm' while keeping "midnight-dark" selected -> FilterChanged
        assert_eq!(
            state.handle_key(key(KeyCode::Backspace)),
            ThemePickerOutcome::FilterChanged
        );
        assert!(state.query.is_empty());
        assert!(!state.filter_active);

        // Typing "cat" switches highlighted theme to "catppuccin-mocha" -> PreviewChanged
        assert_eq!(
            state.handle_key(key(KeyCode::Char('c'))),
            ThemePickerOutcome::PreviewChanged("catppuccin-mocha".to_string())
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Char('a'))),
            ThemePickerOutcome::FilterChanged
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Char('t'))),
            ThemePickerOutcome::FilterChanged
        );
        assert_eq!(state.filtered.len(), 2);

        // Control / Alt / Super shortcuts are ignored (except Ctrl+N / Ctrl+P)
        assert_eq!(
            state.handle_key(key_mod(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            ThemePickerOutcome::None
        );
        assert_eq!(
            state.handle_key(key_mod(KeyCode::Char('x'), KeyModifiers::ALT)),
            ThemePickerOutcome::None
        );
        assert_eq!(
            state.handle_key(key_mod(KeyCode::Char('k'), KeyModifiers::SUPER)),
            ThemePickerOutcome::None
        );
        assert_eq!(state.query, "cat");

        // Windows European AltGr (CONTROL | ALT + symbol) is accepted into filter
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        assert_eq!(
            state.handle_key(key_mod(KeyCode::Char('-'), altgr)),
            ThemePickerOutcome::FilterChanged
        );
        assert_eq!(state.query, "cat-");
        // Ctrl+Alt+alphanumeric is still rejected
        assert_eq!(
            state.handle_key(key_mod(KeyCode::Char('a'), altgr)),
            ThemePickerOutcome::None
        );

        // Paste strips control characters and updates preview
        let mut paste_state = ThemePickerState::new(builtin_catalog(), "midnight-dark");
        assert_eq!(paste_state.handle_paste("\n\r\t"), ThemePickerOutcome::None);
        assert_eq!(
            paste_state.handle_paste("drac\n"),
            ThemePickerOutcome::PreviewChanged("dracula".to_string())
        );
        assert_eq!(paste_state.query, "drac");
    }

    #[test]
    fn handle_key_enter_confirms_and_esc_clears_filter_then_reverts() {
        let mut state = ThemePickerState::new(builtin_catalog(), "midnight-dark")
            .with_original("editorial-dark");
        assert_eq!(state.original_theme_id(), "editorial-dark");
        assert_eq!(state.entry_by_id("dracula").unwrap().label, "Dracula");

        // Filter to Dracula -> first Esc clears filter and snaps preview back to active_id
        assert_eq!(
            state.handle_paste("dracula"),
            ThemePickerOutcome::PreviewChanged("dracula".to_string())
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Esc)),
            ThemePickerOutcome::PreviewChanged("midnight-dark".to_string())
        );
        assert!(state.query.is_empty());
        assert!(!state.filter_active);

        // Second Esc cancels and reverts to custom original_theme_id
        assert_eq!(
            state.handle_key(key(KeyCode::Esc)),
            ThemePickerOutcome::Cancelled {
                revert_to: "editorial-dark".to_string(),
            }
        );

        // Direct Esc without filter after navigating immediately cancels & reverts
        let mut nav_state = ThemePickerState::new(builtin_catalog(), "tokyo-night");
        assert_eq!(
            nav_state.handle_key(key(KeyCode::Down)),
            ThemePickerOutcome::PreviewChanged("gruvbox-dark".to_string())
        );
        assert_eq!(
            nav_state.handle_key(key(KeyCode::Esc)),
            ThemePickerOutcome::Cancelled {
                revert_to: "tokyo-night".to_string(),
            }
        );

        // Navigate and press Enter -> Confirmed(id) and updates active_id
        let mut confirm_state = ThemePickerState::new(builtin_catalog(), "midnight-dark");
        assert_eq!(
            confirm_state.handle_paste("nord"),
            ThemePickerOutcome::PreviewChanged("nord".to_string())
        );
        assert_eq!(
            confirm_state.handle_key(key(KeyCode::Enter)),
            ThemePickerOutcome::Confirmed("nord".to_string())
        );
        assert_eq!(confirm_state.active_id, "nord");
    }

    #[test]
    fn handle_key_empty_filter_results_handled_safely() {
        let mut state = ThemePickerState::new(builtin_catalog(), "midnight-dark");

        // Narrow to "cat" (2 matches), then add 'z' -> 0 matches
        assert_eq!(
            state.handle_paste("cat"),
            ThemePickerOutcome::PreviewChanged("catppuccin-mocha".to_string())
        );
        assert_eq!(
            state.handle_key(key(KeyCode::Char('z'))),
            ThemePickerOutcome::FilterChanged
        );
        assert!(state.filtered.is_empty());
        assert!(state.selected_entry().is_none());

        // Navigation and Enter on empty filtered list are safe no-ops
        for code in [
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Enter,
        ] {
            assert_eq!(state.handle_key(key(code)), ThemePickerOutcome::None);
        }

        // Backspace restores matches and emits PreviewChanged
        assert_eq!(
            state.handle_key(key(KeyCode::Backspace)),
            ThemePickerOutcome::PreviewChanged("catppuccin-mocha".to_string())
        );
        assert_eq!(state.filtered.len(), 2);

        // Push 'z' again -> Esc clears filter and restores preview to midnight-dark
        assert_eq!(
            state.handle_key(key(KeyCode::Char('z'))),
            ThemePickerOutcome::FilterChanged
        );
        assert!(state.filtered.is_empty());
        assert_eq!(
            state.handle_key(key(KeyCode::Esc)),
            ThemePickerOutcome::PreviewChanged("midnight-dark".to_string())
        );
        assert_eq!(state.filtered.len(), 16);
        assert_eq!(
            state.handle_key(key(KeyCode::Esc)),
            ThemePickerOutcome::Cancelled {
                revert_to: "midnight-dark".to_string(),
            }
        );
    }
}
