//! CJK- and emoji-aware terminal display-width text utilities and sticky viewport math.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Formats a non-negative integer with ASCII thousands separators (e.g. `3777` -> `"3,777"`).
#[must_use]
pub fn format_thousands(n: usize) -> String {
    let digits = n.to_string();
    let len = digits.len();
    if len <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(len + len / 3);
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Truncates `s` to fit within `max_width` terminal display cells, appending `…` if trimmed.
#[must_use]
pub fn truncate_width(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max_width {
        return s.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }
    truncate_with_suffix(s, max_width - 1, "…")
}

/// Truncates to `max_width` terminal cells, using ASCII dots when `ascii` is set.
#[must_use]
pub fn truncate_width_ascii(s: &str, max_width: usize, ascii: bool) -> String {
    if !ascii {
        return truncate_width(s, max_width);
    }
    if UnicodeWidthStr::width(s) <= max_width {
        return s.to_string();
    }
    if max_width <= 3 {
        return ".".repeat(max_width);
    }
    truncate_with_suffix(s, max_width - 3, "...")
}

fn truncate_with_suffix(s: &str, budget: usize, suffix: &str) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for ch in s.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push_str(suffix);
    out
}

/// Truncates `s` in the middle (`prefix…suffix`) preserving both start and end by display width.
#[must_use]
pub fn middle_truncate(s: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max_width {
        return s.to_string();
    }
    if max_width <= 3 {
        return truncate_width(s, max_width);
    }
    let budget = max_width - 1;
    let left_budget = budget.div_ceil(2);
    let right_budget = budget / 2;

    let mut left = String::new();
    let mut left_used = 0usize;
    for ch in s.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if left_used + w > left_budget {
            break;
        }
        left.push(ch);
        left_used += w;
    }

    let mut right_rev: Vec<char> = Vec::new();
    let mut right_used = 0usize;
    for ch in s.chars().rev() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if right_used + w > right_budget {
            break;
        }
        right_rev.push(ch);
        right_used += w;
    }
    right_rev.reverse();
    let right: String = right_rev.into_iter().collect();

    format!("{left}…{right}")
}

/// Clamps the top visible scroll offset so `selected` stays inside `offset..offset + viewport`.
///
/// Preserves `current_offset` whenever `selected` is already visible within the window,
/// scrolling minimally upward or downward when `selected` moves out of bounds and
/// clamping stale offsets when `total` shrinks.
#[must_use]
pub fn selection_offset(
    selected: usize,
    total: usize,
    viewport: usize,
    current_offset: usize,
) -> usize {
    if viewport == 0 || total == 0 || total <= viewport {
        return 0;
    }
    let clamped_selected = selected.min(total - 1);
    let max_offset = total - viewport;
    let mut offset = current_offset.min(max_offset);

    if clamped_selected < offset {
        offset = clamped_selected;
    } else if clamped_selected >= offset + viewport {
        offset = clamped_selected + 1 - viewport;
    }

    offset.min(max_offset)
}

fn split_wrap_tokens(s: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut start = 0usize;
    let mut prev_ws: Option<bool> = None;
    for (idx, ch) in s.char_indices() {
        let is_ws = ch.is_whitespace();
        let is_wide = UnicodeWidthChar::width(ch).unwrap_or(0) >= 2;
        if is_wide {
            if idx > start {
                tokens.push(&s[start..idx]);
            }
            let end = idx + ch.len_utf8();
            tokens.push(&s[idx..end]);
            start = end;
            prev_ws = None;
            continue;
        }
        if let Some(pw) = prev_ws {
            if pw != is_ws && idx > start {
                tokens.push(&s[start..idx]);
                start = idx;
            }
        }
        prev_ws = Some(is_ws);
    }
    if start < s.len() {
        tokens.push(&s[start..]);
    }
    tokens
}

fn wrap_single_paragraph(text: &str, max_w: usize, out: &mut Vec<String>) {
    let mut cur = String::new();
    let mut cur_w = 0usize;
    let start_len = out.len();
    for token in split_wrap_tokens(text) {
        let tw = UnicodeWidthStr::width(token);
        if cur_w > 0 && cur_w + tw > max_w {
            out.push(cur.trim_end().to_string());
            cur.clear();
            cur_w = 0;
            if token.trim().is_empty() {
                continue;
            }
        }
        if tw <= max_w {
            cur.push_str(token);
            cur_w += tw;
        } else {
            for ch in token.chars() {
                let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
                if cur_w + cw > max_w && cur_w > 0 {
                    out.push(std::mem::take(&mut cur));
                    cur_w = 0;
                }
                cur.push(ch);
                cur_w += cw;
            }
        }
    }
    if !cur.is_empty() || out.len() == start_len {
        out.push(cur.trim_end().to_string());
    }
}

/// Soft-wraps plain text to `max_w` terminal display columns with CJK and emoji width safety.
///
/// Explicit `\n` (and `\r\n`) line breaks are preserved. Returns an empty `Vec` when
/// `max_w == 0`.
#[must_use]
pub fn wrap_plain_text(text: &str, max_w: usize) -> Vec<String> {
    if max_w == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let para = para.strip_suffix('\r').unwrap_or(para);
        wrap_single_paragraph(para, max_w, &mut lines);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_thousands_handles_small_and_large_numbers() {
        assert_eq!(format_thousands(0), "0");
        assert_eq!(format_thousands(42), "42");
        assert_eq!(format_thousands(999), "999");
        assert_eq!(format_thousands(1_000), "1,000");
        assert_eq!(format_thousands(3_777), "3,777");
        assert_eq!(format_thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn truncate_width_ascii_respects_display_cells() {
        assert_eq!(truncate_width_ascii("hello", 5, true), "hello");
        assert_eq!(truncate_width_ascii("hello world", 6, true), "hel...");
        assert_eq!(truncate_width_ascii("hello world", 6, false), "hello…");
        for width in 0..=3 {
            assert_eq!(
                truncate_width_ascii("hello", width, true),
                ".".repeat(width)
            );
        }
        assert_eq!(truncate_width_ascii("日本語の本", 8, true), "日本...");
        assert_eq!(truncate_width_ascii("日", 2, true), "日");
    }

    #[test]
    fn truncate_width_respects_cjk_and_edge_widths() {
        assert_eq!(truncate_width("hello", 0), "");
        assert_eq!(truncate_width("hello", 1), "…");
        assert_eq!(truncate_width("hello", 5), "hello");
        assert_eq!(truncate_width("hello world", 6), "hello…");
        assert_eq!(truncate_width("한글문서제목", 7), "한글문…");
        assert_eq!(
            UnicodeWidthStr::width(truncate_width("한글문서제목", 7).as_str()),
            7
        );
        // Even width 6: budget = 5 -> "한글" (4 cols) + "…" (1 col) = 5 <= 6.
        let fit6 = truncate_width("한글문서제목", 6);
        assert_eq!(fit6, "한글…");
        assert!(UnicodeWidthStr::width(fit6.as_str()) <= 6);
    }

    #[test]
    fn middle_truncate_preserves_prefix_and_suffix_with_cjk() {
        assert_eq!(middle_truncate("abcdef", 0), "");
        assert_eq!(middle_truncate("abcdef", 6), "abcdef");
        assert_eq!(middle_truncate("abcdef", 3), "ab…");

        let mid = middle_truncate("BiteFoundry/google/docs/설계문서.md", 18);
        assert!(UnicodeWidthStr::width(mid.as_str()) <= 18);
        assert!(mid.contains('…'));
        assert!(mid.starts_with("Bite"));
        assert!(mid.ends_with(".md"));
    }

    #[test]
    fn selection_offset_clamps_and_scrolls_minimally() {
        assert_eq!(selection_offset(0, 0, 10, 0), 0);
        assert_eq!(selection_offset(5, 10, 0, 3), 0);
        assert_eq!(selection_offset(2, 5, 10, 4), 0);

        // Selected already inside viewport -> keep current offset stable.
        assert_eq!(selection_offset(12, 20, 5, 10), 10);
        assert_eq!(selection_offset(10, 20, 5, 10), 10);
        assert_eq!(selection_offset(14, 20, 5, 10), 10);

        // Scroll up minimally when selected moves above offset.
        assert_eq!(selection_offset(9, 20, 5, 10), 9);

        // Scroll down minimally when selected moves past offset + viewport.
        assert_eq!(selection_offset(15, 20, 5, 10), 11);

        // Clamp out-of-bounds selected and stale current_offset.
        assert_eq!(selection_offset(99, 20, 5, 0), 15);
        assert_eq!(selection_offset(16, 20, 5, 50), 15);
    }

    #[test]
    fn wrap_plain_text_handles_ascii_cjk_emoji_and_newlines() {
        assert!(wrap_plain_text("hello", 0).is_empty());
        assert_eq!(wrap_plain_text("", 10), vec![""]);
        assert_eq!(
            wrap_plain_text("hello world from rust", 11),
            vec!["hello world", "from rust"]
        );
        assert_eq!(
            wrap_plain_text("한글테스트문서", 4),
            vec!["한글", "테스", "트문", "서"]
        );
        assert_eq!(wrap_plain_text("a\nb\n\nc", 10), vec!["a", "b", "", "c"]);
        // Oversized single ASCII token splits cleanly by column width.
        assert_eq!(wrap_plain_text("abcdefgh", 3), vec!["abc", "def", "gh"]);
        // Wide char with max_w == 1 still terminates and emits one glyph per line.
        assert_eq!(wrap_plain_text("한글", 1), vec!["한", "글"]);
    }
}
