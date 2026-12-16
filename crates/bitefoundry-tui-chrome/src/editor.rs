//! A byte-indexed editor for single-line and wrapped terminal fields.

use crate::{edit_line, fill_surface, is_actionable_key, FrameStyles, HangulComposer};
use bitefoundry_tui_mouse::{
    visual_col_to_byte_offset, visual_row_count, wrapped_click_to_byte_offset,
};
use ratatui::{
    buffer::Buffer,
    crossterm::event::{KeyCode, KeyEvent},
    layout::Rect,
    style::{Modifier, Style},
};
use std::ops::Range;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Composition lives in the prefix. The visible preedit already belongs to the draft.
#[derive(Default)]
pub struct Editor {
    /// Call [`Self::flush`] before changing input mode or replacing the draft.
    pub hangul: bool,
    /// Byte offset of the insertion point.
    pub caret: usize,
    /// Absolute terminal position from the last active draw, if visible.
    pub cursor: Option<(u16, u16)>,
    composer: HangulComposer,
    width: u16,
    clipped_rows: usize,
    scroll: usize,
}

impl Editor {
    pub fn new(hangul: bool) -> Self {
        Self {
            hangul,
            ..Self::default()
        }
    }

    /// Commit the visible preedit without changing the draft.
    pub fn flush(&mut self) {
        self.composer.flush();
    }

    pub fn composing(&self) -> bool {
        self.composer.is_composing()
    }

    /// Wrapping width for vertical movement. Zero means no soft wrapping.
    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn set_width(&mut self, width: u16) {
        self.width = width;
    }

    /// Number of visual rows hidden above the field by its parent.
    pub fn clipped_rows(&self) -> usize {
        self.clipped_rows
    }

    pub fn set_clipped_rows(&mut self, rows: usize) {
        self.clipped_rows = rows;
    }

    /// First visible row of a field drawn with [`draw_multiline_wrapped`].
    pub fn scroll(&self) -> usize {
        self.scroll
    }

    /// Store the row returned by [`draw_multiline_wrapped`].
    pub fn set_scroll(&mut self, row: usize) {
        self.scroll = row;
    }

    /// Call when this editor moves to another field.
    pub fn reset_scroll(&mut self) {
        self.scroll = 0;
    }

    /// Returns true for editing keys. Navigation only moves the caret.
    pub fn edit(&mut self, s: &mut String, key: KeyEvent, ime: bool) -> bool {
        if !is_actionable_key(key) {
            return false;
        }
        self.caret = s.floor_char_boundary(self.caret);
        let mut tail = s.split_off(self.caret);
        let composer = if self.hangul && ime {
            Some(&mut self.composer)
        } else {
            self.flush();
            None
        };
        let changed = edit_line(s, key, composer);
        self.caret = s.len();
        if !changed {
            match key.code {
                KeyCode::Left => self.caret = s.floor_char_boundary(self.caret.saturating_sub(1)),
                KeyCode::Right => self.caret += tail.chars().next().map_or(0, char::len_utf8),
                KeyCode::Home => self.caret = s.rfind('\n').map_or(0, |n| n + 1),
                KeyCode::End => self.caret += tail.find('\n').unwrap_or(tail.len()),
                KeyCode::Delete if !tail.is_empty() => {
                    tail.remove(0);
                }
                _ => {}
            }
        }
        s.push_str(&tail);
        changed || key.code == KeyCode::Delete
    }

    /// Normalize line breaks to LF in multiline fields and remove them otherwise.
    pub fn paste(&mut self, s: &mut String, value: &str, multiline: bool) {
        self.paste_single_line_with(s, value, if multiline { "\n" } else { "" });
    }

    /// Replace each CRLF, CR or LF once, then insert at the caret.
    pub fn paste_single_line_with(
        &mut self,
        s: &mut String,
        value: &str,
        newline_replacement: &str,
    ) {
        self.flush();
        let value = value
            .replace("\r\n", "\n")
            .replace(['\r', '\n'], newline_replacement);
        self.caret = s.floor_char_boundary(self.caret);
        s.insert_str(self.caret, &value);
        self.caret += value.len();
    }

    /// First visible byte of a single line, reserving one column for the cursor.
    pub fn scroll_start(&self, s: &str, w: u16) -> usize {
        let prefix = &s[..s.floor_char_boundary(self.caret)];
        let skip = prefix.width().saturating_sub(w.saturating_sub(1) as usize);
        visual_col_to_byte_offset(prefix, skip as u16)
    }

    fn visual_row(&self, s: &str, w: u16) -> usize {
        let at = s.floor_char_boundary(self.caret);
        let n = visual_row_count(&s[..at], w).saturating_sub(1);
        n + usize::from(at < s.len() && wrapped_click_to_byte_offset(s, w, n + 1, 0, 0) == at)
    }

    /// Move one visual row, returning whether the caret moved.
    pub fn vertical(&mut self, s: &str, down: bool) -> bool {
        let at = s.floor_char_boundary(self.caret);
        self.flush();
        let w = if self.width == 0 {
            u16::MAX
        } else {
            self.width
        };
        let n = self.visual_row(s, w);
        let start = wrapped_click_to_byte_offset(s, w, n, 0, 0);
        let x = s[start..at].width() as u16;
        let dest = if down { n + 1 } else { n.saturating_sub(1) };
        self.caret = wrapped_click_to_byte_offset(s, w, dest, x, 0);
        self.caret != at
    }

    /// Position the caret at an absolute terminal cell in the visible field.
    pub fn click(&mut self, s: &str, r: Rect, x: u16, y: u16, multiline: bool) {
        self.flush();
        let col = x.saturating_sub(r.x);
        self.caret = if multiline {
            let scroll = (self.visual_row(s, r.width) + 1)
                .saturating_sub(r.height as usize)
                .max(self.clipped_rows);
            wrapped_click_to_byte_offset(s, r.width, scroll, col, y.saturating_sub(r.y))
        } else {
            let start = self.scroll_start(s, r.width);
            start + visual_col_to_byte_offset(&s[start..], col)
        };
    }

    /// Byte offset under an absolute cell of a field drawn with [`draw_multiline_wrapped`],
    /// scrolling by the distance the pointer has left the field. Both cells of a wide
    /// glyph select its start.
    pub fn drag_offset(&mut self, text: &str, field: Rect, col: u16, row_y: u16) -> usize {
        if field.is_empty() {
            return text.len();
        }
        let wrapped = wrap_lines(text, field.width, text.len());
        let last_row = wrapped.row_ends.len() - 1;
        let height = usize::from(field.height);
        let max_top = wrapped.row_ends.len().saturating_sub(height);
        let top = self.scroll.min(max_top);
        let target_row = if row_y < field.y {
            self.scroll = top.saturating_sub(usize::from(field.y - row_y));
            self.scroll
        } else if row_y >= field.bottom() {
            self.scroll = (top + usize::from(row_y - field.bottom()) + 1).min(max_top);
            (self.scroll + height - 1).min(last_row)
        } else {
            self.scroll = top;
            (top + usize::from(row_y - field.y)).min(last_row)
        };
        let target_col = col.saturating_sub(field.x);
        (wrapped.glyphs.iter())
            .find(|&&(row, c, _, _, w)| row == target_row && target_col < c + w)
            .map_or(wrapped.row_ends[target_row], |g| g.2)
    }

    /// Paint the visible rows, reversing the cursor and underlining the preedit.
    pub fn draw(
        &mut self,
        buf: &mut Buffer,
        r: Rect,
        s: &str,
        styles: &FrameStyles,
        active: bool,
        multiline: bool,
    ) {
        if active {
            self.cursor = None;
            self.width = r.width;
        }
        if r.is_empty() {
            return;
        }
        let style = if active { styles.selected } else { styles.pill };
        fill_surface(buf, r, style);
        let current = if active && multiline {
            self.visual_row(s, r.width)
        } else {
            0
        };
        let scroll = (current + 1)
            .saturating_sub(r.height as usize)
            .max(self.clipped_rows);
        for dy in 0..r.height {
            let n = scroll + dy as usize;
            let (start, end) = if multiline {
                (
                    wrapped_click_to_byte_offset(s, r.width, n, 0, 0),
                    wrapped_click_to_byte_offset(s, r.width, n, r.width, 0),
                )
            } else {
                (
                    if active {
                        self.scroll_start(s, r.width)
                    } else {
                        0
                    },
                    s.len(),
                )
            };
            let y = r.y + dy;
            buf.set_stringn(r.x, y, &s[start..end], r.width as usize, style);
            if active && n == current {
                let prefix = &s[start..s.floor_char_boundary(self.caret).max(start)];
                let x = r.x + (prefix.width() as u16).min(r.width - 1);
                self.cursor = Some((x, y));
                buf[(x, y)].set_style(style.add_modifier(Modifier::REVERSED));
                if self.composing() {
                    let pre = r.x
                        + (prefix[..prefix.floor_char_boundary(prefix.len().saturating_sub(1))]
                            .width() as u16)
                            .min(r.width - 1);
                    buf[(pre, y)].set_style(style.add_modifier(Modifier::UNDERLINED));
                }
            }
        }
    }
}

/// Styles and overlays for [`draw_multiline_wrapped`].
#[derive(Debug, Clone)]
pub struct MultilineRender<'a> {
    /// Surface and text style.
    pub base: Style,
    /// Byte range drawn with `selection_style` instead of `base`.
    pub selection: Option<Range<usize>>,
    pub selection_style: Style,
    /// Composing text, underlined while the text before the caret ends with it.
    pub preedit: Option<&'a str>,
}

/// Paint `text` wrapped by glyph into `field` from visual row `scroll`, clamped to the
/// text and moved the least distance that keeps the caret visible. Returns the absolute
/// cursor cell and the first visible row to store with [`Editor::set_scroll`].
pub fn draw_multiline_wrapped(
    buf: &mut Buffer,
    field: Rect,
    text: &str,
    caret: usize,
    scroll: usize,
    style: &MultilineRender<'_>,
) -> (Option<(u16, u16)>, usize) {
    if field.is_empty() {
        return (None, scroll);
    }
    let caret = text.floor_char_boundary(caret);
    let composing = (style.preedit)
        .filter(|p| text[..caret].ends_with(p))
        .map(|p| caret - p.len()..caret);
    let wrapped = wrap_lines(text, field.width, caret);
    let (crow, ccol) = wrapped.caret;
    let height = usize::from(field.height);
    let top = scroll
        .min(wrapped.row_ends.len().saturating_sub(height))
        .min(crow)
        .max((crow + 1).saturating_sub(height));
    fill_surface(buf, field, style.base);
    let mut tmp = [0u8; 4];
    let visible = (wrapped.glyphs.iter())
        .skip_while(|g| g.0 < top)
        .take_while(|g| g.0 - top < height);
    for &(row, col, at, ch, w) in visible {
        let mut cell = if style.selection.as_ref().is_some_and(|s| s.contains(&at)) {
            style.selection_style
        } else {
            style.base
        };
        if composing.as_ref().is_some_and(|p| p.contains(&at)) {
            cell = cell.add_modifier(Modifier::UNDERLINED);
        }
        let y = field.y + (row - top) as u16;
        buf.set_stringn(field.x + col, y, ch.encode_utf8(&mut tmp), w.into(), cell);
    }
    (Some((field.x + ccol, field.y + (crow - top) as u16)), top)
}

/// Text broken at newlines and before each glyph that would overflow the width.
struct Wrapped {
    /// `(row, col, byte, char, width)` of each drawn glyph, in text order.
    glyphs: Vec<(usize, u16, usize, char, u16)>,
    /// End byte of each visual row.
    row_ends: Vec<usize>,
    /// Row and column of the caret, kept inside the width.
    caret: (usize, u16),
}

fn wrap_lines(text: &str, width: u16, caret: usize) -> Wrapped {
    let (mut glyphs, mut row_ends) = (Vec::new(), Vec::new());
    let (mut row, mut col, mut cursor) = (0, 0, None);
    for (at, ch) in text.char_indices() {
        if ch == '\n' {
            if at == caret {
                cursor = Some((row, col));
            }
            row_ends.push(at);
            (row, col) = (row + 1, 0);
            continue;
        }
        // Control characters have no width and are not drawn.
        let w = ch.width().unwrap_or(0) as u16;
        if col + w > width && col > 0 {
            row_ends.push(at);
            (row, col) = (row + 1, 0);
        }
        if at == caret {
            cursor = Some((row, col));
        }
        if w > 0 {
            glyphs.push((row, col, at, ch, w));
        }
        col += w;
    }
    row_ends.push(text.len());
    let (crow, ccol) = cursor.unwrap_or((row, col));
    Wrapped {
        glyphs,
        row_ends,
        caret: (crow, ccol.min(width.saturating_sub(1))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitefoundry_theme::{editorial_light, SemanticStyles};
    use ratatui::{crossterm::event::KeyModifiers, style::Color};

    const PLAIN: MultilineRender<'static> = MultilineRender {
        base: Style::new(),
        selection: None,
        selection_style: Style::new(),
        preedit: None,
    };

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn compose_and_backspace_before_a_suffix() {
        let mut e = Editor::new(true);
        let mut s = String::from("가Z");
        e.caret = "가".len();
        for c in "gks".chars() {
            assert!(e.edit(&mut s, key(KeyCode::Char(c)), true));
        }
        assert_eq!(s, "가한Z");
        assert!(e.composing());
        assert!(e.edit(&mut s, key(KeyCode::Backspace), true));
        assert_eq!(s, "가하Z");
        assert_eq!(e.caret, "가하".len());
        e.paste_single_line_with(&mut s, "봄", " ");
        assert!(!e.composing());
        assert_eq!(s, "가하봄Z");
    }

    #[test]
    fn plain_input_commits_preedit_before_composition_resumes() {
        let mut e = Editor::new(true);
        let mut s = String::new();
        e.edit(&mut s, key(KeyCode::Char('r')), true);
        e.edit(&mut s, key(KeyCode::Char('x')), false);
        e.edit(&mut s, key(KeyCode::Char('k')), true);
        assert_eq!(s, "ㄱxㅏ");
    }

    #[test]
    fn editing_clamps_to_utf8_boundaries_and_navigates_lines() {
        let mut e = Editor::new(true);
        let mut s = String::from("a\n한글");
        e.caret = 3;
        assert!(e.edit(&mut s, key(KeyCode::Char('r')), false));
        assert_eq!(s, "a\nr한글");
        assert!(!e.edit(&mut s, key(KeyCode::Right), true));
        assert_eq!(e.caret, "a\nr한".len());
        assert!(e.edit(&mut s, key(KeyCode::Delete), true));
        assert_eq!(s, "a\nr한");
        e.edit(&mut s, key(KeyCode::Home), true);
        assert_eq!(e.caret, 2);
        e.edit(&mut s, key(KeyCode::End), true);
        assert_eq!(e.caret, s.len());
        e.edit(&mut s, key(KeyCode::Left), true);
        assert_eq!(e.caret, 3);
    }

    #[test]
    fn paste_replaces_each_line_ending_once() {
        let mut e = Editor::default();
        let input = "a\r\nb\rc\nd";
        let mut s = String::from("끝");
        e.caret = 2;
        e.paste(&mut s, input, false);
        assert_eq!(s, "abcd끝");
        e.paste_single_line_with(&mut s, input, " ");
        assert_eq!(s, "abcda b c d끝");
        e.caret = usize::MAX;
        e.paste(&mut s, input, true);
        assert_eq!(s, "abcda b c d끝a\nb\nc\nd");
        assert_eq!(e.caret, s.len());
    }

    #[test]
    fn vertical_preserves_columns_across_wraps_and_newlines() {
        let mut e = Editor::default();
        e.set_width(4);
        let s = "abcd한글\n123";
        e.caret = 2;
        assert!(!e.vertical(s, false));
        assert!(e.vertical(s, true));
        assert_eq!(e.caret, "abcd한".len());
        assert!(e.vertical(s, true));
        assert_eq!(e.caret, "abcd한글\n12".len());
        assert!(e.vertical(s, false));
        assert_eq!(e.caret, "abcd한".len());
    }

    #[test]
    fn click_uses_scrolled_cjk_boundaries() {
        let mut e = Editor::default();
        let s = "가한Z";
        let r = Rect::new(4, 5, 4, 1);
        e.caret = s.len();
        assert_eq!(e.scroll_start(s, r.width), "가".len());
        e.click(s, r, 5, 5, false);
        assert_eq!(e.caret, "가한".len());
        e.set_clipped_rows(1);
        e.click("abcd한글", r, 5, 5, true);
        assert_eq!(e.caret, "abcd한".len());
    }

    #[test]
    fn draw_tracks_visible_cursor_and_preedit() {
        let st = FrameStyles::from_semantic(&SemanticStyles::new(editorial_light()));
        let r = Rect::new(3, 2, 4, 1);
        let mut buf = Buffer::empty(r);
        let mut e = Editor::new(true);
        let mut s = String::from("abc\n");
        e.caret = s.len();
        e.edit(&mut s, key(KeyCode::Char('g')), true);
        e.draw(&mut buf, r, &s, &st, true, true);
        assert_eq!(e.width(), 4);
        assert_eq!(e.cursor, Some((5, 2)));
        assert_eq!(buf[(3, 2)].symbol(), "ㅎ");
        assert!(buf[(3, 2)].modifier.contains(Modifier::UNDERLINED));
        assert!(buf[(5, 2)].modifier.contains(Modifier::REVERSED));
        e.flush();
        e.caret = 0;
        e.set_clipped_rows(1);
        assert_eq!(e.clipped_rows(), 1);
        e.draw(&mut buf, r, &s, &st, true, true);
        assert_eq!(buf[(3, 2)].symbol(), "ㅎ");
        assert_eq!(e.cursor, None);
    }

    #[test]
    fn multiline_draw_keeps_scroll_and_caret_visible() {
        let field = Rect::new(2, 1, 4, 2);
        let mut buf = Buffer::empty(Rect::new(0, 0, 8, 4));
        let empty = Rect::new(2, 1, 0, 2);
        assert_eq!(
            draw_multiline_wrapped(&mut buf, empty, "ab", 0, 7, &PLAIN),
            (None, 7)
        );
        let s = "abcd한글\n123";
        let draw = |buf: &mut Buffer, s, caret, scroll| {
            draw_multiline_wrapped(buf, field, s, caret, scroll, &PLAIN)
        };
        assert_eq!(draw(&mut buf, s, s.len(), 0), (Some((5, 2)), 1));
        assert_eq!(buf[(2, 1)].symbol(), "한");
        assert_eq!(buf[(2, 2)].symbol(), "1");
        assert_eq!(draw(&mut buf, s, "abcd".len(), 1), (Some((2, 1)), 1));
        assert_eq!(draw(&mut buf, s, "abcd".len(), 0), (Some((2, 2)), 0));
        assert_eq!(draw(&mut buf, s, 0, 1), (Some((2, 1)), 0));
        assert_eq!(draw(&mut buf, "ab", 2, 1), (Some((4, 1)), 0));
        assert_eq!(buf[(2, 2)].symbol(), " ");
    }

    #[test]
    fn multiline_draw_styles_selection_and_preedit_suffix() {
        let r = Rect::new(0, 0, 6, 1);
        let style = MultilineRender {
            selection: Some(0.."가".len()),
            selection_style: Style::new().bg(Color::Blue),
            preedit: Some("다"),
            ..PLAIN
        };
        let s = "가나다";
        let mut buf = Buffer::empty(r);
        assert_eq!(
            draw_multiline_wrapped(&mut buf, r, s, s.len(), 0, &style),
            (Some((5, 0)), 0)
        );
        assert_eq!(buf[(0, 0)].bg, Color::Blue);
        assert_eq!(buf[(2, 0)].bg, Color::Reset);
        assert!(buf[(4, 0)].modifier.contains(Modifier::UNDERLINED));
        assert!(!buf[(2, 0)].modifier.contains(Modifier::UNDERLINED));
        let mut buf = Buffer::empty(r);
        draw_multiline_wrapped(&mut buf, r, s, "가".len(), 0, &style);
        assert!(!buf[(4, 0)].modifier.contains(Modifier::UNDERLINED));
    }

    #[test]
    fn drag_offset_selects_wide_glyph_start_from_either_cell() {
        let mut e = Editor::default();
        let r = Rect::new(10, 3, 4, 1);
        assert_eq!(
            [10, 11, 12, 13].map(|x| e.drag_offset("가나", r, x, 3)),
            [0, 0, 3, 3]
        );
        assert_eq!(
            e.drag_offset("가\n나", Rect::new(10, 3, 4, 2), 13, 3),
            "가".len()
        );
        assert_eq!(
            e.drag_offset("가나", Rect::new(10, 3, 0, 1), 10, 3),
            "가나".len()
        );
    }

    #[test]
    fn drag_offset_scrolls_past_edges_and_clamps_stale_scroll() {
        let mut e = Editor::default();
        let r = Rect::new(0, 5, 3, 2);
        let s = "a\nb\nc\nd";
        e.set_scroll(2);
        assert_eq!(e.drag_offset(s, r, 0, 5), 4);
        assert_eq!(e.drag_offset(s, r, 0, 4), 2);
        assert_eq!(e.scroll(), 1);
        assert_eq!(e.drag_offset(s, r, 0, 7), 6);
        assert_eq!(e.scroll(), 2);
        e.reset_scroll();
        assert_eq!(e.drag_offset(s, r, 0, 7), 4);
        assert_eq!(e.scroll(), 1);
        e.set_scroll(9);
        assert_eq!(e.drag_offset("a\nb", r, 0, 6), 2);
        assert_eq!(e.scroll(), 0);
    }

    #[test]
    fn click_without_draw_follows_caret_not_stored_scroll() {
        let mut e = Editor::default();
        let s = "=1\n둘\n셋";
        e.caret = s.len();
        e.click(s, Rect::new(1, 1, 6, 2), 1, 2, true);
        assert_eq!(e.caret, "=1\n둘\n".len());
        assert_eq!(e.scroll(), 0);
    }
}
