//! CJK- and soft-wrap-aware click-to-cursor byte offset calculation for text composers.

use unicode_width::UnicodeWidthChar;

/// Maps a visual screen column `target_col` within a single visual `line` to a valid UTF-8
/// character boundary byte offset in `0..=line.len()`.
///
/// - Uses [`UnicodeWidthChar`] so Korean/CJK and emoji glyphs (display width 2) advance two
///   columns.
/// - Clicking the right half of a wide glyph rounds to the boundary immediately *after* the
///   glyph (including any trailing zero-width combining marks or variation selectors).
/// - Clicking past the end of `line` returns `line.len()`.
#[must_use]
pub fn visual_col_to_byte_offset(line: &str, target_col: u16) -> usize {
    let mut col: u16 = 0;
    let mut iter = line.char_indices().peekable();

    while let Some((byte_idx, ch)) = iter.next() {
        let w = ch.width().unwrap_or(0) as u16;
        if w == 0 {
            continue;
        }

        if target_col <= col {
            return byte_idx;
        }

        let next_col = col.saturating_add(w);
        if target_col < next_col {
            // Click landed inside a wide glyph (w >= 2). Round to the nearest boundary.
            let offset_in_glyph = target_col.saturating_sub(col);
            if offset_in_glyph.saturating_mul(2) >= w {
                let mut end = byte_idx + ch.len_utf8();
                while let Some(&(next_idx, next_ch)) = iter.peek() {
                    if next_ch.width().unwrap_or(0) == 0 {
                        end = next_idx + next_ch.len_utf8();
                        iter.next();
                    } else {
                        break;
                    }
                }
                return end;
            }
            return byte_idx;
        }

        col = next_col;
    }

    line.len()
}

/// Maps a click at `(click_col, click_row)` inside a soft-wrapped, scrolled text viewport
/// of width `inner_width` to a valid UTF-8 character boundary byte offset in `0..=text.len()`.
///
/// - Splits logical lines on `'\n'` (ignoring trailing `'\r'` in CRLF lines so end-of-line
///   clicks stay before the newline sequence).
/// - Soft-wraps each logical line at `inner_width` visual columns without splitting wide glyphs.
/// - Applies `scroll_row` vertical scroll offset.
/// - Clicking below the last visual row returns `text.len()`.
#[must_use]
pub fn wrapped_click_to_byte_offset(
    text: &str,
    inner_width: u16,
    scroll_row: usize,
    click_col: u16,
    click_row: u16,
) -> usize {
    if text.is_empty() || inner_width == 0 {
        return 0;
    }

    let target_row = scroll_row.saturating_add(usize::from(click_row));
    let mut visual_row_idx: usize = 0;

    for (line_start, line) in logical_lines_with_offsets(text) {
        let mut found = None;
        for_each_wrapped_row(line_start, line, inner_width, |row_start, row_end| {
            if visual_row_idx == target_row {
                let rel = visual_col_to_byte_offset(&text[row_start..row_end], click_col);
                found = Some(row_start + rel);
            }
            visual_row_idx = visual_row_idx.saturating_add(1);
        });
        if let Some(offset) = found {
            return offset;
        }
    }

    text.len()
}

/// Counts the number of soft-wrapped visual rows produced by `text` at `inner_width`.
#[must_use]
pub fn visual_row_count(text: &str, inner_width: u16) -> usize {
    if inner_width == 0 {
        return 0;
    }
    let mut rows = 0;
    for (line_start, line) in logical_lines_with_offsets(text) {
        for_each_wrapped_row(line_start, line, inner_width, |_, _| {
            rows += 1;
        });
    }
    rows
}

fn logical_lines_with_offsets(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut start = 0usize;
    let mut done = false;

    std::iter::from_fn(move || {
        if done {
            return None;
        }
        let rest = &text[start..];
        if let Some(nl) = rest.find('\n') {
            let line_start = start;
            let raw_line = &rest[..nl];
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            start += nl + 1;
            Some((line_start, line))
        } else {
            done = true;
            let line = rest.strip_suffix('\r').unwrap_or(rest);
            Some((start, line))
        }
    })
}

fn for_each_wrapped_row(
    line_start: usize,
    line: &str,
    inner_width: u16,
    mut emit: impl FnMut(usize, usize),
) {
    if line.is_empty() {
        emit(line_start, line_start);
        return;
    }

    let mut row_start = line_start;
    let mut row_w: u16 = 0;

    for (rel_idx, ch) in line.char_indices() {
        let w = ch.width().unwrap_or(0) as u16;
        if w > 0 && row_w > 0 && row_w.saturating_add(w) > inner_width {
            emit(row_start, line_start + rel_idx);
            row_start = line_start + rel_idx;
            row_w = w;
        } else {
            row_w = row_w.saturating_add(w);
        }
    }

    emit(row_start, line_start + line.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_col_ascii_and_cjk_right_half_rounding() {
        assert_eq!(visual_col_to_byte_offset("hello", 0), 0);
        assert_eq!(visual_col_to_byte_offset("hello", 2), 2);
        assert_eq!(visual_col_to_byte_offset("hello", 99), 5);

        // "a한b": 'a' col 0 (0..1), '한' cols 1..3 (1..4), 'b' col 3 (4..5).
        let s = "a한b";
        assert_eq!(visual_col_to_byte_offset(s, 0), 0);
        assert_eq!(visual_col_to_byte_offset(s, 1), 1); // left half of '한'
        assert_eq!(visual_col_to_byte_offset(s, 2), 4); // right half of '한' -> after '한'
        assert_eq!(visual_col_to_byte_offset(s, 3), 4); // before 'b'
        assert_eq!(visual_col_to_byte_offset(s, 4), 5); // past end
    }

    #[test]
    fn combining_marks_are_never_split() {
        // "e\u{0301}x": 'e' + acute combining mark (width 1 total), then 'x'.
        let s = "e\u{0301}x";
        assert_eq!(visual_col_to_byte_offset(s, 0), 0);
        assert_eq!(visual_col_to_byte_offset(s, 1), 3);
        assert!(s.is_char_boundary(visual_col_to_byte_offset(s, 1)));
    }

    #[test]
    fn wrapped_click_multiline_cjk_and_scroll() {
        // Width 3:
        // Logical line 0: "한글a" -> row 0: "한" (0..3), row 1: "글a" (3..7)
        // Logical line 1: "xy"   -> row 2: "xy" (8..10)
        let text = "한글a\nxy";
        assert_eq!(visual_row_count(text, 3), 3);

        assert_eq!(wrapped_click_to_byte_offset(text, 3, 0, 0, 0), 0);
        assert_eq!(wrapped_click_to_byte_offset(text, 3, 0, 1, 0), 3);
        assert_eq!(wrapped_click_to_byte_offset(text, 3, 0, 0, 1), 3);
        assert_eq!(wrapped_click_to_byte_offset(text, 3, 0, 1, 1), 6);
        assert_eq!(wrapped_click_to_byte_offset(text, 3, 0, 2, 1), 6);
        assert_eq!(wrapped_click_to_byte_offset(text, 3, 0, 1, 2), 9);
        // With scroll_row = 1, click_row = 1 lands on visual row 2 ("xy").
        assert_eq!(wrapped_click_to_byte_offset(text, 3, 1, 1, 1), 9);
        // Clicking below all rows clamps to end of text.
        assert_eq!(wrapped_click_to_byte_offset(text, 3, 0, 0, 10), text.len());
    }

    #[test]
    fn trailing_newline_and_crlf() {
        let text = "ab\r\ncd\n";
        assert_eq!(visual_row_count(text, 10), 3);
        // End of line 0 lands before "\r\n" (byte 2).
        assert_eq!(wrapped_click_to_byte_offset(text, 10, 0, 10, 0), 2);
        // Start of line 1 is byte 4 ('c').
        assert_eq!(wrapped_click_to_byte_offset(text, 10, 0, 0, 1), 4);
        // Empty trailing line 2 is byte 7 (end of string).
        assert_eq!(wrapped_click_to_byte_offset(text, 10, 0, 0, 2), 7);
    }
}
