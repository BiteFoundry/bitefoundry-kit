//! File path (+ optional caption) input modal with leading-`~` home expansion.

use std::path::{Path, PathBuf};

use bitefoundry_theme::SemanticStyles;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthChar;

use super::{draw_modal_card, put_truncated, ModalStyles};
use crate::guard::centered_modal_rect;
use crate::ime::{is_actionable_key, printable_text_char};

/// Expands a leading `~`, `~/`, or `~\` in `raw` against an explicit `home` directory.
#[must_use]
pub fn expand_path_against(raw: &str, home: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return home.join(rest);
    }
    PathBuf::from(trimmed)
}

/// Expands a leading `~`, `~/`, or `~\` in `raw` using `HOME` / `USERPROFILE` (falling back
/// to `.` if neither environment variable is set).
#[must_use]
pub fn expand_path_with_home(raw: &str) -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    expand_path_against(raw, &home)
}

/// Result of handling a [`KeyEvent`] inside [`PathInputState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathInputOutcome {
    /// The user submitted a validated path (and optional caption).
    Submitted { path: PathBuf, caption: String },
    /// The modal consumed the key and remains open.
    Handled,
    /// The user cancelled the modal (`Esc` or `Ctrl+C`).
    Closed,
}

/// Stateful local path (+ optional caption) modal input.
#[derive(Debug, Clone)]
pub struct PathInputState {
    pub title: String,
    pub path: String,
    pub caption: String,
    /// Active input field: `0` = path, `1` = caption (when `show_caption` is true).
    pub field: usize,
    pub show_caption: bool,
    pub require_existing_file: bool,
    pub error: Option<String>,
    pub hint: String,
}

impl Default for PathInputState {
    fn default() -> Self {
        Self::new("Send File · Tab Field · Enter Submit · Esc Cancel")
    }
}

impl PathInputState {
    /// Creates a new [`PathInputState`] with path + optional caption fields and file existence check.
    #[must_use]
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            path: String::new(),
            caption: String::new(),
            field: 0,
            show_caption: true,
            require_existing_file: true,
            error: None,
            hint: "Leading ~ expands to your home directory".to_string(),
        }
    }

    /// Shows or hides the secondary caption input field.
    #[must_use]
    pub const fn with_caption_field(mut self, show: bool) -> Self {
        self.show_caption = show;
        if !show {
            self.field = 0;
        }
        self
    }

    /// Configures whether submission verifies that the expanded path exists and is a file.
    #[must_use]
    pub const fn with_require_existing_file(mut self, require: bool) -> Self {
        self.require_existing_file = require;
        self
    }

    /// Sets the bottom helper hint displayed when there is no validation error.
    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    /// Sets the active field (`0` = path, `1` = caption if shown).
    pub fn set_field(&mut self, field: usize) {
        self.field = if self.show_caption { field % 2 } else { 0 };
        self.error = None;
    }

    /// Cycles focus to the next field.
    pub fn next_field(&mut self) {
        self.set_field(self.field + 1);
    }

    /// Cycles focus to the previous field.
    pub fn prev_field(&mut self) {
        self.set_field(self.field + 1);
    }

    fn active_mut(&mut self) -> &mut String {
        if self.field == 0 || !self.show_caption {
            &mut self.path
        } else {
            &mut self.caption
        }
    }

    /// Appends pasted text (newlines stripped) into the focused input field.
    pub fn handle_paste(&mut self, text: &str) {
        let clean = text.replace(['\r', '\n'], "");
        if !clean.is_empty() {
            self.active_mut().push_str(&clean);
            self.error = None;
        }
    }

    /// Processes a single terminal [`KeyEvent`].
    pub fn handle_key(&mut self, key: KeyEvent) -> PathInputOutcome {
        if !is_actionable_key(key) {
            return PathInputOutcome::Handled;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            return PathInputOutcome::Closed;
        }
        match key.code {
            KeyCode::Esc => PathInputOutcome::Closed,
            KeyCode::Tab | KeyCode::Down => {
                self.next_field();
                PathInputOutcome::Handled
            }
            KeyCode::BackTab | KeyCode::Up => {
                self.prev_field();
                PathInputOutcome::Handled
            }
            KeyCode::Backspace => {
                self.active_mut().pop();
                self.error = None;
                PathInputOutcome::Handled
            }
            KeyCode::Enter => {
                let raw = self.path.trim().to_string();
                if raw.is_empty() {
                    self.field = 0;
                    self.error = Some("Enter a file path".to_string());
                    return PathInputOutcome::Handled;
                }
                let expanded = expand_path_with_home(&raw);
                if self.require_existing_file {
                    if !expanded.exists() {
                        self.field = 0;
                        self.error = Some(format!("File not found: {}", expanded.display()));
                        return PathInputOutcome::Handled;
                    }
                    if !expanded.is_file() {
                        self.field = 0;
                        self.error = Some(format!("Not a file: {}", expanded.display()));
                        return PathInputOutcome::Handled;
                    }
                }
                PathInputOutcome::Submitted {
                    path: expanded,
                    caption: self.caption.trim().to_string(),
                }
            }
            _ => {
                if let Some(ch) = printable_text_char(key) {
                    self.active_mut().push(ch);
                    self.error = None;
                }
                PathInputOutcome::Handled
            }
        }
    }
}

/// Tail-windows a single-line text input so the cursor end remains visible within `max_width`.
fn tail_window(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let mut widths: Vec<(char, usize)> = text
        .chars()
        .map(|c| (c, UnicodeWidthChar::width(c).unwrap_or(0)))
        .collect();
    let total: usize = widths.iter().map(|(_, w)| *w).sum();
    if total <= max_width {
        return text.to_string();
    }
    let budget = max_width.saturating_sub(1);
    let mut kept = Vec::new();
    let mut used = 0usize;
    while let Some((ch, cw)) = widths.pop() {
        if used + cw > budget {
            break;
        }
        kept.push(ch);
        used += cw;
    }
    kept.reverse();
    let mut out = String::with_capacity(text.len());
    out.push('‹');
    for ch in kept {
        out.push(ch);
    }
    out
}

/// Renders a centered, CJK-safe path input modal and returns its painted [`Rect`].
pub fn render_path_input_modal(
    buf: &mut Buffer,
    area: Rect,
    state: &PathInputState,
    semantic: &SemanticStyles,
) -> Rect {
    let area = area.intersection(buf.area);
    let desired_h = if state.show_caption { 9 } else { 6 };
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
    let input_w = w.saturating_sub(4).max(1);
    let mut y = inner.y;

    // Path label + input
    put_truncated(
        buf,
        inner.x,
        y,
        " File path (~ expands to home)",
        w,
        styles.muted,
    );
    y = y.saturating_add(1);
    if y < inner.bottom() {
        let pstyle = if state.field == 0 {
            styles.accent
        } else {
            styles.muted
        };
        buf.set_stringn(inner.x, y, " > ", w.min(3), pstyle);
        let tail = tail_window(&state.path, input_w);
        let display = if state.field == 0 {
            format!("{tail}▏")
        } else {
            tail
        };
        put_truncated(
            buf,
            inner.x.saturating_add(3),
            y,
            &display,
            w.saturating_sub(3),
            styles.surface,
        );
        y = y.saturating_add(1);
    }

    if state.show_caption && y.saturating_add(2) < inner.bottom() {
        y = y.saturating_add(1);
        put_truncated(
            buf,
            inner.x,
            y,
            " Caption (optional · Tab to switch)",
            w,
            styles.muted,
        );
        y = y.saturating_add(1);
        let cstyle = if state.field == 1 {
            styles.accent
        } else {
            styles.muted
        };
        buf.set_stringn(inner.x, y, " > ", w.min(3), cstyle);
        let tail = tail_window(&state.caption, input_w);
        let display = if state.field == 1 {
            format!("{tail}▏")
        } else {
            tail
        };
        put_truncated(
            buf,
            inner.x.saturating_add(3),
            y,
            &display,
            w.saturating_sub(3),
            styles.surface,
        );
    }

    let footer_y = inner.bottom() - 1;
    if footer_y >= inner.y + 2 {
        match &state.error {
            Some(err) => {
                let line = format!(" Error: {err}");
                put_truncated(buf, inner.x, footer_y, &line, w, styles.error);
            }
            None => {
                let line = format!(" {}", state.hint);
                put_truncated(buf, inner.x, footer_y, &line, w, styles.muted);
            }
        }
    }
    rect
}

#[cfg(test)]
mod tests {
    use bitefoundry_theme::{editorial_light, SemanticStyles};

    use super::*;

    #[test]
    fn expand_path_expands_only_leading_tilde_and_validates_input() {
        let home = PathBuf::from("/home/tester");
        assert_eq!(expand_path_against("~", &home), home);
        assert_eq!(
            expand_path_against("~/a/b.png", &home),
            home.join("a/b.png")
        );
        assert_eq!(
            expand_path_against(r"~\a\b.png", &home),
            home.join(r"a\b.png")
        );
        assert_eq!(
            expand_path_against(" x/~/y ", &home),
            PathBuf::from("x/~/y")
        );
        assert_eq!(
            expand_path_with_home("plain/file.txt"),
            PathBuf::from("plain/file.txt")
        );

        // Empty submission sets error without closing.
        let mut state = PathInputState::default();
        assert_eq!(
            state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            PathInputOutcome::Handled
        );
        assert!(state.error.is_some());

        // Non-file-existence mode accepts arbitrary path + caption.
        let mut free = PathInputState::new("Save As").with_require_existing_file(false);
        free.handle_paste("notes/out.md");
        free.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(free.field, 1);
        free.handle_paste("Draft");
        assert_eq!(
            free.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            PathInputOutcome::Submitted {
                path: PathBuf::from("notes/out.md"),
                caption: "Draft".to_string(),
            }
        );

        let semantic = SemanticStyles::new(editorial_light());
        let area = Rect::new(0, 0, 80, 16);
        let mut buf = Buffer::empty(area);
        let rect = render_path_input_modal(&mut buf, area, &free, &semantic);
        assert!(!rect.is_empty());
    }
}
