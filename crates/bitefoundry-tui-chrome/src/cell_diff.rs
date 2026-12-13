//! Terminal cell output with caller-provided color conversion and text sanitization.

use ratatui::{
    buffer::Buffer,
    style::{Color, Modifier, Style},
    text::Span,
};
use std::borrow::Cow;
use std::io::{self, Write};
use unicode_width::UnicodeWidthStr;

/// Sanitize inline text, clip at a grapheme boundary and pad to exactly `max_cols` columns.
pub fn fit_cols_with<F>(s: &str, max_cols: usize, sanitize: F) -> String
where
    F: Fn(&str) -> Cow<'_, str>,
{
    let mut out = String::new();
    append_cols(&mut out, &sanitize(s), max_cols);
    out
}

fn append_cols(out: &mut String, text: &str, cols: usize) {
    let mut used = 0;
    for glyph in Span::raw(text).styled_graphemes(Style::default()) {
        let width = glyph.symbol.width();
        if used + width > cols {
            break;
        }
        out.push_str(glyph.symbol);
        used += width;
    }
    out.extend(std::iter::repeat_n(' ', cols - used));
}

/// Write contiguous runs of changed cells as ANSI truecolor, redrawing the entire
/// area if the previous buffer is absent or has different bounds. Supply an inline
/// sanitizer such as `bitefoundry_runtime::sanitize_terminal_inline` for untrusted text.
pub fn write_chrome<C, F>(
    out: &mut impl Write,
    buf: &Buffer,
    prev: Option<&Buffer>,
    default_bg_rgb: (u8, u8, u8),
    default_fg_rgb: (u8, u8, u8),
    color_to_rgb: C,
    sanitize_cell: F,
) -> io::Result<()>
where
    C: Fn(Color, (u8, u8, u8)) -> (u8, u8, u8),
    F: Fn(&str) -> Cow<'_, str>,
{
    let rect = buf.area;
    let prev = prev.filter(|b| b.area == rect);
    let mut text = String::new();
    for y in rect.y..rect.bottom() {
        let changed = |x| {
            prev.is_none_or(|old| {
                old[(x, y)] != buf[(x, y)]
                    // The blank under a wide glyph can compare equal after it shrinks.
                    || (x > rect.x
                        && old[(x - 1, y)].symbol() != buf[(x - 1, y)].symbol()
                        && sanitize_cell(old[(x - 1, y)].symbol()).width() == 2
                        && sanitize_cell(buf[(x - 1, y)].symbol()).width() != 2)
            })
        };
        let mut x = rect.x;
        while x < rect.right() {
            let first = &buf[(x, y)];
            if !changed(x) {
                let width = sanitize_cell(first.symbol()).width().max(1);
                x += width.min(usize::from(rect.right() - x)) as u16;
                continue;
            }
            let start = x;
            text.clear();
            while x < rect.right() {
                let cell = &buf[(x, y)];
                if !changed(x)
                    || (cell.bg, cell.fg, cell.modifier) != (first.bg, first.fg, first.modifier)
                {
                    break;
                }
                let symbol = sanitize_cell(cell.symbol());
                let cols = symbol.width().max(1).min(usize::from(rect.right() - x));
                append_cols(&mut text, &symbol, cols);
                x += cols as u16;
            }
            let bg = color_to_rgb(first.bg, default_bg_rgb);
            let fg = color_to_rgb(first.fg, default_fg_rgb);
            for (flag, code) in [
                (Modifier::BOLD, 1),
                (Modifier::DIM, 2),
                (Modifier::ITALIC, 3),
                (Modifier::UNDERLINED, 4),
                (Modifier::REVERSED, 7),
                (Modifier::CROSSED_OUT, 9),
            ] {
                if first.modifier.contains(flag) {
                    write!(out, "\x1b[{code}m")?;
                }
            }
            write!(
                out,
                "\x1b[{};{}H\x1b[48;2;{};{};{}m\x1b[38;2;{};{};{}m{}\x1b[0m",
                u32::from(y) + 1,
                u32::from(start) + 1,
                bg.0,
                bg.1,
                bg.2,
                fg.0,
                fg.1,
                fg.2,
                text
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    fn sanitize(s: &str) -> Cow<'_, str> {
        Cow::Owned(s.replace("\x1b[31m", "").replace(char::is_control, ""))
    }

    fn render(buf: &Buffer, prev: Option<&Buffer>) -> String {
        let mut out = Vec::new();
        write_chrome(
            &mut out,
            buf,
            prev,
            (1, 2, 3),
            (4, 5, 6),
            |color, fallback| match color {
                Color::Rgb(r, g, b) => (r, g, b),
                _ => fallback,
            },
            sanitize,
        )
        .unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn first_frame_and_area_change_repaint_even_default_cells() {
        let mut buf = Buffer::empty(Rect::new(2, 3, 3, 1));
        buf[(3, 3)].set_symbol("x");
        let expected = "\x1b[4;3H\x1b[48;2;1;2;3m\x1b[38;2;4;5;6m x \x1b[0m";
        assert_eq!(render(&buf, None), expected);
        let old = Buffer::empty(Rect::new(0, 0, 3, 1));
        assert_eq!(render(&buf, Some(&old)), expected);
    }

    #[test]
    fn diff_skips_unchanged_cells_and_splits_at_style_changes() {
        let old = Buffer::with_lines(["abcde"]);
        assert!(render(&old, Some(&old)).is_empty());
        let mut buf = Buffer::with_lines(["ABcDE"]);
        let last = &mut buf[(4, 0)];
        last.set_bg(Color::Rgb(7, 8, 9))
            .set_fg(Color::Rgb(10, 11, 12));
        last.modifier = Modifier::BOLD
            | Modifier::DIM
            | Modifier::ITALIC
            | Modifier::UNDERLINED
            | Modifier::REVERSED
            | Modifier::CROSSED_OUT;
        assert_eq!(
            render(&buf, Some(&old)),
            concat!(
                "\x1b[1;1H\x1b[48;2;1;2;3m\x1b[38;2;4;5;6mAB\x1b[0m",
                "\x1b[1;4H\x1b[48;2;1;2;3m\x1b[38;2;4;5;6mD\x1b[0m",
                "\x1b[1m\x1b[2m\x1b[3m\x1b[4m\x1b[7m\x1b[9m",
                "\x1b[1;5H\x1b[48;2;7;8;9m\x1b[38;2;10;11;12mE\x1b[0m",
            )
        );
    }

    #[test]
    fn shrinking_wide_glyph_repaints_its_unchanged_trailing_space() {
        let old = Buffer::with_lines(["가한z"]);
        let buf = Buffer::with_lines(["가x z"]);
        assert_eq!(old[(3, 0)], buf[(3, 0)]);
        assert_eq!(
            render(&buf, Some(&old)),
            "\x1b[1;3H\x1b[48;2;1;2;3m\x1b[38;2;4;5;6mx \x1b[0m"
        );
    }

    #[test]
    fn sanitizes_cell_before_writing_terminal_output() {
        let mut buf = Buffer::with_lines(["ab"]);
        buf[(0, 0)].set_symbol("\x1b[31mX\x07");
        assert_eq!(
            render(&buf, None),
            "\x1b[1;1H\x1b[48;2;1;2;3m\x1b[38;2;4;5;6mXb\x1b[0m"
        );
        let mut next = buf.clone();
        next[(1, 0)].set_symbol("c");
        assert_eq!(
            render(&next, Some(&buf)),
            "\x1b[1;2H\x1b[48;2;1;2;3m\x1b[38;2;4;5;6mc\x1b[0m"
        );
    }

    #[test]
    fn clips_whole_graphemes_after_sanitization_and_pads_exactly() {
        assert_eq!(fit_cols_with("\x1b[31m한글", 3, sanitize), "한 ");
        assert_eq!(fit_cols_with("a👩‍💻b", 2, sanitize), "a ");
        assert_eq!(fit_cols_with("👩‍💻", 4, sanitize), "👩‍💻  ");
        assert_eq!(fit_cols_with("한", 0, sanitize), "");
    }
}
