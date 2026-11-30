//! Buffer-based universal drag text selection, highlight overlay, and OSC 52 clipboard encoding.

use ratatui_core::buffer::Buffer;
use ratatui_core::layout::{Position, Rect};
use ratatui_core::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

/// Minimum Manhattan drag distance (in cells) before a mouse press transitions into
/// active text selection, preventing normal clicks from triggering selection.
pub const DRAG_ACTIVATION_THRESHOLD: u16 = 2;

/// State machine for pane-clamped mouse drag text selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DragSelectionState {
    /// No mouse drag in progress.
    #[default]
    Idle,
    /// Left button pressed inside `pane`; waiting for movement >= 2 cells to activate.
    Pending {
        /// Bounding pane rectangle that clamps the selection.
        pane: Rect,
        /// Initial press position (clamped inside `pane`).
        anchor: Position,
    },
    /// Actively selecting text from `anchor` to `cursor` inside `pane`.
    Active {
        /// Bounding pane rectangle that clamps the selection.
        pane: Rect,
        /// Initial press position (clamped inside `pane`).
        anchor: Position,
        /// Current cursor position (clamped inside `pane`).
        cursor: Position,
    },
}

impl DragSelectionState {
    /// Records a left-button press inside `pane`.
    ///
    /// Empty panes (`width == 0 || height == 0`) keep the state [`DragSelectionState::Idle`].
    pub fn on_down(&mut self, pane: Rect, pos: Position) {
        if pane.width == 0 || pane.height == 0 {
            *self = Self::Idle;
            return;
        }
        *self = Self::Pending {
            pane,
            anchor: clamp_to_rect(pos, pane),
        };
    }

    /// Updates the drag state with a new pointer position.
    ///
    /// Returns `true` if a text selection is active (either newly activated after moving
    /// at least 2 cells in Manhattan distance from the anchor, or continuing an active drag).
    pub fn on_drag(&mut self, pos: Position) -> bool {
        match *self {
            Self::Idle => false,
            Self::Pending { pane, anchor } => {
                let cursor = clamp_to_rect(pos, pane);
                let dist = anchor
                    .x
                    .abs_diff(cursor.x)
                    .saturating_add(anchor.y.abs_diff(cursor.y));
                if dist >= DRAG_ACTIVATION_THRESHOLD {
                    *self = Self::Active {
                        pane,
                        anchor,
                        cursor,
                    };
                    true
                } else {
                    false
                }
            }
            Self::Active { pane, anchor, .. } => {
                let cursor = clamp_to_rect(pos, pane);
                *self = Self::Active {
                    pane,
                    anchor,
                    cursor,
                };
                true
            }
        }
    }

    /// Completes the gesture on left-button release and resets the state to [`Self::Idle`].
    ///
    /// Returns `Some((pane, anchor, cursor))` only when the gesture had entered [`Self::Active`].
    pub fn on_up(&mut self, pos: Position) -> Option<(Rect, Position, Position)> {
        match std::mem::take(self) {
            Self::Active { pane, anchor, .. } => {
                let cursor = clamp_to_rect(pos, pane);
                Some((pane, anchor, cursor))
            }
            Self::Idle | Self::Pending { .. } => None,
        }
    }

    /// Cancels any pending or active selection immediately.
    pub fn clear(&mut self) {
        *self = Self::Idle;
    }

    /// Returns `(pane, anchor, cursor)` while a selection is [`Self::Active`].
    #[must_use]
    pub const fn active_range(&self) -> Option<(Rect, Position, Position)> {
        match *self {
            Self::Active {
                pane,
                anchor,
                cursor,
            } => Some((pane, anchor, cursor)),
            Self::Idle | Self::Pending { .. } => None,
        }
    }

    /// Returns `true` when actively selecting text.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }

    /// Returns `true` when a press was recorded and waiting for drag threshold.
    #[must_use]
    pub const fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }
}

/// Orders two positions in reading order (top-left to bottom-right).
#[must_use]
pub const fn normalize_range(a: Position, b: Position) -> (Position, Position) {
    if a.y < b.y || (a.y == b.y && a.x <= b.x) {
        (a, b)
    } else {
        (b, a)
    }
}

/// Extracts plain text from a rendered Ratatui [`Buffer`] between `anchor` and `cursor`,
/// strictly clamped to `pane` (and `buf.area`).
///
/// - Handles forward and backward drags as well as single-line and multi-line selections.
/// - Skips trailing continuation cells of wide CJK/emoji glyphs (display width >= 2) and
///   empty/zero-width continuation cells so wide characters are never duplicated.
/// - Trims trailing ASCII spaces on each selected line and joins lines with `'\n'`.
#[must_use]
pub fn extract_selection_text(
    buf: &Buffer,
    pane: Rect,
    anchor: Position,
    cursor: Position,
) -> String {
    let effective = pane.intersection(buf.area);
    if effective.width == 0 || effective.height == 0 {
        return String::new();
    }

    let (start, end) = normalize_range(
        clamp_to_rect(anchor, effective),
        clamp_to_rect(cursor, effective),
    );
    let max_col = effective.right().saturating_sub(1);
    let line_count = usize::from(end.y.saturating_sub(start.y)) + 1;
    let mut lines = Vec::with_capacity(line_count);

    for row in start.y..=end.y {
        let mut col = if row == start.y { start.x } else { effective.x };
        let col_end = if row == end.y { end.x } else { max_col };
        let mut line = String::new();

        // If selection starts on the trailing placeholder cell of a wide glyph immediately
        // to its left, skip the placeholder so no spurious leading space is emitted.
        if col > effective.x && is_wide_continuation(buf, col, row) {
            col = col.saturating_add(1);
        }

        while col <= col_end {
            let sym = buf[(col, row)].symbol();
            if sym.is_empty() {
                col = col.saturating_add(1);
                continue;
            }
            let width = UnicodeWidthStr::width(sym);
            if width == 0 {
                col = col.saturating_add(1);
                continue;
            }
            line.push_str(sym);
            let step = u16::try_from(width).unwrap_or(1).max(1);
            col = col.saturating_add(step);
        }

        lines.push(line.trim_end_matches(' ').to_owned());
    }

    lines.join("\n")
}

/// Overlays a selection highlight style onto cells between `anchor` and `cursor`,
/// strictly clamped to `pane` (and `buf.area`).
///
/// When `style == Style::default()`, [`Modifier::REVERSED`] is applied automatically.
pub fn render_selection_highlight(
    buf: &mut Buffer,
    pane: Rect,
    anchor: Position,
    cursor: Position,
    style: Style,
) {
    let effective = pane.intersection(buf.area);
    if effective.width == 0 || effective.height == 0 {
        return;
    }

    let effective_style = if style == Style::default() {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        style
    };

    let (start, end) = normalize_range(
        clamp_to_rect(anchor, effective),
        clamp_to_rect(cursor, effective),
    );
    let max_col = effective.right().saturating_sub(1);

    for row in start.y..=end.y {
        let col_start = if row == start.y { start.x } else { effective.x };
        let col_end = if row == end.y { end.x } else { max_col };
        for col in col_start..=col_end {
            buf[(col, row)].set_style(effective_style);
        }
    }
}

/// Encodes `text` as an OSC 52 terminal clipboard escape sequence (`\x1b]52;c;<b64>\x07`).
#[must_use]
pub fn encode_osc52(text: &str) -> String {
    let b64 = encode_base64(text.as_bytes());
    let mut out = String::with_capacity(b64.len() + 8);
    out.push_str("\x1b]52;c;");
    out.push_str(&b64);
    out.push('\x07');
    out
}

/// Encodes `text` as an OSC 52 sequence wrapped in a tmux DCS passthrough envelope
/// (`\x1bPtmux;\x1b\x1b]52;c;<b64>\x07\x1b\\`).
#[must_use]
pub fn encode_osc52_tmux(text: &str) -> String {
    let b64 = encode_base64(text.as_bytes());
    let mut out = String::with_capacity(b64.len() + 18);
    out.push_str("\x1bPtmux;\x1b\x1b]52;c;");
    out.push_str(&b64);
    out.push_str("\x07\x1b\\");
    out
}

/// Encodes `text` as an OSC 52 clipboard sequence, wrapping in tmux DCS passthrough
/// when `in_tmux` is `true` and emitting a plain OSC 52 sequence when `false`.
#[must_use]
pub fn encode_osc52_with_tmux(text: &str, in_tmux: bool) -> String {
    if in_tmux {
        encode_osc52_tmux(text)
    } else {
        encode_osc52(text)
    }
}

/// Encodes `text` as an OSC 52 clipboard sequence, automatically wrapping in tmux DCS
/// passthrough when running inside tmux (non-empty `TMUX` environment variable).
#[must_use]
pub fn encode_osc52_auto(text: &str) -> String {
    let in_tmux = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
    encode_osc52_with_tmux(text, in_tmux)
}

fn is_wide_continuation(buf: &Buffer, col: u16, row: u16) -> bool {
    let cur = buf[(col, row)].symbol();
    if cur != " " && !cur.is_empty() {
        return false;
    }
    let prev = buf[(col.saturating_sub(1), row)].symbol();
    UnicodeWidthStr::width(prev) >= 2
}

const fn clamp_to_rect(pos: Position, rect: Rect) -> Position {
    if rect.width == 0 || rect.height == 0 {
        return Position::new(rect.x, rect.y);
    }
    let max_x = rect.x.saturating_add(rect.width.saturating_sub(1));
    let max_y = rect.y.saturating_add(rect.height.saturating_sub(1));
    let x = if pos.x < rect.x {
        rect.x
    } else if pos.x > max_x {
        max_x
    } else {
        pos.x
    };
    let y = if pos.y < rect.y {
        rect.y
    } else if pos.y > max_y {
        max_y
    } else {
        pos.y
    };
    Position::new(x, y)
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use ratatui_core::style::Color;

    use super::*;

    #[test]
    fn drag_threshold_and_clamping() {
        let pane = Rect::new(2, 1, 20, 5);
        let mut sel = DragSelectionState::default();

        sel.on_down(pane, Position::new(5, 2));
        assert!(sel.is_pending());
        assert!(!sel.on_drag(Position::new(6, 2)));
        assert_eq!(sel.on_up(Position::new(6, 2)), None);

        sel.on_down(pane, Position::new(5, 2));
        assert!(sel.on_drag(Position::new(6, 3)));
        assert!(sel.is_active());
        assert!(sel.on_drag(Position::new(99, 99)));
        assert_eq!(
            sel.active_range(),
            Some((pane, Position::new(5, 2), Position::new(21, 5)))
        );
        assert_eq!(
            sel.on_up(Position::new(10, 3)),
            Some((pane, Position::new(5, 2), Position::new(10, 3)))
        );
        assert_eq!(sel, DragSelectionState::Idle);
    }

    #[test]
    fn extract_cjk_emoji_and_multiline_clamped() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 2));
        buf.set_string(0, 0, "SB│안녕 Rust 🚀!  ", Style::default());
        buf.set_string(0, 1, "SB│Second line    ", Style::default());
        let pane = Rect::new(3, 0, 17, 2);

        assert_eq!(
            extract_selection_text(&buf, pane, Position::new(0, 0), Position::new(19, 1)),
            "안녕 Rust 🚀!\nSecond line"
        );
        assert_eq!(
            extract_selection_text(&buf, pane, Position::new(11, 0), Position::new(4, 0)),
            "녕 Rust"
        );
    }

    #[test]
    fn highlight_and_osc52() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 10, 2));
        let pane = Rect::new(1, 0, 8, 2);
        render_selection_highlight(
            &mut buf,
            pane,
            Position::new(2, 0),
            Position::new(4, 0),
            Style::default(),
        );
        assert!(buf[(2, 0)].modifier.contains(Modifier::REVERSED));
        assert!(!buf[(5, 0)].modifier.contains(Modifier::REVERSED));

        render_selection_highlight(
            &mut buf,
            pane,
            Position::new(3, 1),
            Position::new(4, 1),
            Style::default().bg(Color::Blue),
        );
        assert_eq!(buf[(3, 1)].bg, Color::Blue);

        assert_eq!(encode_osc52(""), "\x1b]52;c;\x07");
        assert_eq!(encode_osc52("f"), "\x1b]52;c;Zg==\x07");
        assert_eq!(encode_osc52("fo"), "\x1b]52;c;Zm8=\x07");
        assert_eq!(encode_osc52("foo"), "\x1b]52;c;Zm9v\x07");
        assert_eq!(encode_osc52("한글"), "\x1b]52;c;7ZWc6riA\x07");
        assert_eq!(
            encode_osc52_tmux("Hello"),
            "\x1bPtmux;\x1b\x1b]52;c;SGVsbG8=\x07\x1b\\"
        );
    }

    #[test]
    fn encode_osc52_with_tmux_and_auto_utf8_cjk() {
        let samples = ["", "Hello, world!", "한글", "한글 日本語 中文 🚀"];
        for text in samples {
            let plain = encode_osc52_with_tmux(text, false);
            assert_eq!(plain, encode_osc52(text));
            assert!(plain.starts_with("\x1b]52;c;"));
            assert!(plain.ends_with('\x07'));

            let tmux = encode_osc52_with_tmux(text, true);
            assert_eq!(tmux, encode_osc52_tmux(text));
            assert!(tmux.starts_with("\x1bPtmux;\x1b\x1b]52;c;"));
            assert!(tmux.ends_with("\x07\x1b\\"));
        }

        // Verify exact UTF-8/CJK base64 payload in both plain and tmux modes.
        assert_eq!(
            encode_osc52_with_tmux("한글", false),
            "\x1b]52;c;7ZWc6riA\x07"
        );
        assert_eq!(
            encode_osc52_with_tmux("한글", true),
            "\x1bPtmux;\x1b\x1b]52;c;7ZWc6riA\x07\x1b\\"
        );

        // encode_osc52_auto matches the current process's TMUX environment setting.
        let in_tmux = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
        assert_eq!(
            encode_osc52_auto("한글 🚀"),
            encode_osc52_with_tmux("한글 🚀", in_tmux)
        );
    }
}
