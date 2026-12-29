//! Editing primitives for a text field an IME composes into: the committed text with its caret
//! and selection, and spans that stay on their bytes while the text around them is edited. Pure
//! data, no window or GPU access. Which field owns a composition is up to the app.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

/// Committed text with a grapheme-aware caret. `anchor == cursor` means no selection.
#[derive(Default)]
pub struct TextArea {
    pub text: String,
    pub cursor: usize,
    pub anchor: usize,
}

impl TextArea {
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    /// Replaces the selection (or inserts at the caret) and puts the caret after `s`.
    /// Returns the byte range that was replaced.
    pub fn insert(&mut self, s: &str) -> Range<usize> {
        let selection = self.selection();
        self.cursor = selection.start + s.len();
        self.anchor = self.cursor;
        self.text.replace_range(selection.clone(), s);
        selection
    }

    /// Deletes the selection, or the whole grapheme cluster before the caret (a Hangul syllable,
    /// a ZWJ emoji sequence, a base letter with its combining marks). Returns the deleted range.
    pub fn backspace(&mut self) -> Range<usize> {
        if self.anchor == self.cursor {
            self.anchor = self.previous_boundary();
        }
        self.insert("")
    }

    /// Arrow keys: collapse a selection to its edge, else move one grapheme cluster.
    pub fn step(&mut self, forward: bool) {
        let selection = self.selection();
        self.cursor = match (selection.is_empty(), forward) {
            (false, true) => selection.end,
            (false, false) => selection.start,
            (true, true) => {
                let next = self.text[self.cursor..].graphemes(true).next();
                self.cursor + next.map_or(0, str::len)
            }
            (true, false) => self.previous_boundary(),
        };
        self.anchor = self.cursor;
    }

    /// Shift+arrow: moves the caret one grapheme cluster and keeps the anchor.
    pub fn step_extend(&mut self, forward: bool) {
        self.cursor = if forward {
            self.next_boundary()
        } else {
            self.previous_boundary()
        };
    }

    /// Home: the caret goes to the start of its line (lines are broken by `\n` only);
    /// `extend` keeps the anchor.
    pub fn home(&mut self, extend: bool) {
        let start = self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1);
        self.place(start, extend);
    }

    /// End: the caret goes to the end of its line; `extend` keeps the anchor.
    pub fn end(&mut self, extend: bool) {
        let rest = self.text[self.cursor..].find('\n');
        let end = rest.map_or(self.text.len(), |i| self.cursor + i);
        self.place(end, extend);
    }

    /// Deletes the selection, or the whole grapheme cluster after the caret. Returns the
    /// deleted range.
    pub fn delete_forward(&mut self) -> Range<usize> {
        if self.anchor == self.cursor {
            self.anchor = self.next_boundary();
        }
        self.insert("")
    }

    /// Removes `spans` (ordered, disjoint) and inserts `text` at `at`, a position at or in
    /// front of the first of them, whatever was typed, pasted or selected since the spans were
    /// taken. A caret or selection end inside a removed span moves to where the span was; one
    /// at or behind `at` ends up behind the inserted text.
    pub fn replace_spans(&mut self, spans: &[Range<usize>], at: usize, text: &str) {
        for span in spans.iter().rev() {
            for offset in [&mut self.cursor, &mut self.anchor] {
                if *offset > span.start {
                    *offset = (*offset).max(span.end) - span.len();
                }
            }
            self.text.replace_range(span.clone(), "");
        }
        for offset in [&mut self.cursor, &mut self.anchor] {
            if *offset >= at {
                *offset += text.len();
            }
        }
        self.text.insert_str(at, text);
    }

    /// Caret placement from a pointer hit-test; `extend` keeps the anchor (drag selection).
    /// The offset comes from the view, so it is snapped to a char boundary of the current text.
    pub fn place(&mut self, offset: usize, extend: bool) {
        let offset = snap(&self.text, offset);
        self.cursor = offset;
        if !extend {
            self.anchor = offset;
        }
    }

    fn previous_boundary(&self) -> usize {
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self) -> usize {
        let next = self.text[self.cursor..].graphemes(true).next();
        self.cursor + next.map_or(0, str::len)
    }
}

/// The bytes `edit` of a text were just replaced by `inserted` bytes: keeps `spans` (ordered,
/// disjoint, non-empty) on the same bytes of it. Bytes the edit removed leave their span;
/// inserted bytes are never part of one, so an insertion inside a span splits it. `anchor` is
/// the start of the first span, or once nothing of them is left a plain position that stays in
/// front of text inserted at it.
pub fn track_edit(
    spans: &mut Vec<Range<usize>>,
    anchor: &mut usize,
    edit: Range<usize>,
    inserted: usize,
) {
    // Where an offset at or behind the end of the edit is now.
    let behind = |offset: usize| offset - edit.end + edit.start + inserted;
    let mut kept: Vec<Range<usize>> = Vec::with_capacity(spans.len() + 1);
    for span in spans.iter() {
        // What is left of the span before the edit and behind it.
        let before = span.start..span.end.min(edit.start);
        let after = span.start.max(edit.end)..span.end;
        for left in [
            before,
            behind(after.start)..behind(after.end.max(after.start)),
        ] {
            match kept.last_mut() {
                _ if left.is_empty() => {}
                // A pure deletion leaves its two sides touching: one span again.
                Some(last) if last.end == left.start => last.end = left.end,
                _ => kept.push(left),
            }
        }
    }
    *anchor = match kept.first() {
        Some(first) => first.start,
        // Nothing pinned is left: the anchor is a plain position that stays in front of
        // text inserted at it.
        None if *anchor < edit.start => *anchor,
        None if *anchor > edit.end => behind(*anchor),
        None => edit.start,
    };
    *spans = kept;
}

/// The nearest char boundary of `text` at or before `offset`.
fn snap(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILY: &str = "👨\u{200d}👩\u{200d}👧\u{200d}👦";

    #[test]
    fn clusters_delete_and_step_as_one_and_a_hit_test_offset_is_snapped() {
        let text = format!("가{FAMILY}e\u{301}🇰🇷각");
        let mut area = TextArea::default();
        area.insert(&text);
        area.step(false);
        area.step(false);
        assert_eq!(area.cursor, text.len() - "🇰🇷각".len());
        area.step(true);
        area.step(true);
        let mut expected: Vec<&str> = text.graphemes(true).collect();
        assert_eq!(expected.len(), 5);
        while expected.pop().is_some() {
            area.backspace();
            assert_eq!(area.text, expected.concat());
        }
        assert_eq!(area.backspace(), 0..0, "empty: nothing to delete");
        area.insert("한글");
        area.place(4, false);
        area.place(99, true);
        assert_eq!(area.selection(), 3..6);
        // An arrow key collapses a selection to its edge.
        area.step(false);
        assert_eq!(area.selection(), 3..3);
    }

    #[test]
    fn home_end_shift_arrows_and_delete_move_by_lines_and_whole_clusters() {
        let text = format!("한글\nab{FAMILY}\n");
        let line_end = text.len() - 1;
        let mut area = TextArea {
            text,
            cursor: 8,
            anchor: 8,
        };
        // Home and End stay on the caret's line; with Shift the anchor stays where it was.
        area.home(false);
        assert_eq!((area.cursor, area.anchor), (7, 7));
        area.end(true);
        assert_eq!(area.selection(), 7..line_end);
        // Shift+Left gives the whole family back at once, and Shift+Right takes it again.
        area.step_extend(false);
        assert_eq!(area.selection(), 7..9);
        area.step_extend(true);
        assert_eq!((area.anchor, area.cursor), (7, line_end));
        // Delete removes the selection, and with a caret the whole cluster after it.
        assert_eq!(area.delete_forward(), 7..line_end);
        assert_eq!((area.text.as_str(), area.cursor), ("한글\n\n", 7));
        area.place(0, false);
        assert_eq!(area.delete_forward(), 0..3);
        assert_eq!(area.text, "글\n\n");
        // At the end of the text there is nothing to delete or to extend over.
        area.place(5, false);
        assert_eq!(area.delete_forward(), 5..5);
        area.step_extend(true);
        area.home(false);
        area.end(false);
        assert_eq!((area.text.as_str(), area.selection()), ("글\n\n", 5..5));
        area.place(3, false);
        area.home(true);
        assert_eq!((area.anchor, area.cursor), (3, 0));
    }

    #[test]
    fn tracked_spans_stay_on_their_bytes_through_edits_at_home_in_the_middle_and_at_the_end() {
        // "hello" is followed (a draft as it was sent) while its text is edited around it.
        let mut area = TextArea::default();
        area.insert("hello");
        let (mut spans, mut anchor) = (Vec::from_iter(Some(0..5)), 0);
        let mut edit = |area: &mut TextArea, at: Range<usize>, text: &str| {
            (area.anchor, area.cursor) = (at.start, at.end);
            let replaced = area.insert(text);
            track_edit(&mut spans, &mut anchor, replaced, text.len());
            let followed: Vec<&str> = spans.iter().map(|span| &area.text[span.clone()]).collect();
            (area.text.clone(), followed.concat(), spans.clone())
        };
        let typed = |text: &str, followed: &str, spans: &[(usize, usize)]| {
            let spans: Vec<Range<usize>> = spans.iter().map(|&(from, to)| from..to).collect();
            (text.to_owned(), followed.to_owned(), spans)
        };
        assert_eq!(
            edit(&mut area, 0..0, "X"),
            typed("Xhello", "hello", &[(1, 6)])
        );
        assert_eq!(
            edit(&mut area, 6..6, "YZ"),
            typed("XhelloYZ", "hello", &[(1, 6)])
        );
        // Typed inside: the span splits around what was typed there.
        assert_eq!(
            edit(&mut area, 3..3, "-"),
            typed("Xhe-lloYZ", "hello", &[(1, 3), (4, 7)])
        );
        // A deletion across the split takes its bytes out of both parts, which join again.
        assert_eq!(edit(&mut area, 2..5, ""), typed("XhloYZ", "hlo", &[(1, 4)]));
        // Only what is left of the followed bytes is removed; the caret stays behind `Z`.
        area.place(6, false);
        area.replace_spans(&spans, anchor, "");
        assert_eq!(
            (area.text.as_str(), area.cursor, area.anchor),
            ("XYZ", 3, 3)
        );
    }
}
