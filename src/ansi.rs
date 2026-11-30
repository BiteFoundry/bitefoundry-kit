//! Non-interactive ANSI SGR serializer and optional pager writer for Ratatui [`Line`] slices.
//!
//! Allows BiteFoundry TUI applications to render styled `-p` / `--print` and `--pager`
//! CLI output directly from the same Ratatui `Line` / `Span` document renderer used in
//! interactive mode, honoring [`TerminalColorTier`] (`TrueColor`, `Ansi256`, `Ansi16`,
//! and `NoColor` with guaranteed zero ESC bytes).

use std::fmt::Write as FmtWrite;
use std::io::{self, Write};
use std::process::{Command, Stdio};

use bitefoundry_theme::{quantize_color, TerminalColorTier};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Line;

use crate::terminal::split_command_line;

fn push_modifier_params(modifier: Modifier, params: &mut Vec<String>) {
    if modifier.contains(Modifier::BOLD) {
        params.push("1".to_string());
    }
    if modifier.contains(Modifier::DIM) {
        params.push("2".to_string());
    }
    if modifier.contains(Modifier::ITALIC) {
        params.push("3".to_string());
    }
    if modifier.contains(Modifier::UNDERLINED) {
        params.push("4".to_string());
    }
    if modifier.contains(Modifier::SLOW_BLINK) {
        params.push("5".to_string());
    }
    if modifier.contains(Modifier::RAPID_BLINK) {
        params.push("6".to_string());
    }
    if modifier.contains(Modifier::REVERSED) {
        params.push("7".to_string());
    }
    if modifier.contains(Modifier::HIDDEN) {
        params.push("8".to_string());
    }
    if modifier.contains(Modifier::CROSSED_OUT) {
        params.push("9".to_string());
    }
}

fn push_color_param(color: Color, is_bg: bool, params: &mut Vec<String>) {
    let base: u8 = if is_bg { 40 } else { 30 };
    let bright: u8 = if is_bg { 100 } else { 90 };
    let ext: u8 = if is_bg { 48 } else { 38 };

    match color {
        Color::Reset => {}
        Color::Black => params.push(base.to_string()),
        Color::Red => params.push((base + 1).to_string()),
        Color::Green => params.push((base + 2).to_string()),
        Color::Yellow => params.push((base + 3).to_string()),
        Color::Blue => params.push((base + 4).to_string()),
        Color::Magenta => params.push((base + 5).to_string()),
        Color::Cyan => params.push((base + 6).to_string()),
        Color::Gray => params.push((base + 7).to_string()),
        Color::DarkGray => params.push(bright.to_string()),
        Color::LightRed => params.push((bright + 1).to_string()),
        Color::LightGreen => params.push((bright + 2).to_string()),
        Color::LightYellow => params.push((bright + 3).to_string()),
        Color::LightBlue => params.push((bright + 4).to_string()),
        Color::LightMagenta => params.push((bright + 5).to_string()),
        Color::LightCyan => params.push((bright + 6).to_string()),
        Color::White => params.push((bright + 7).to_string()),
        Color::Indexed(idx) => {
            let mut s = String::new();
            let _ = write!(s, "{ext};5;{idx}");
            params.push(s);
        }
        Color::Rgb(r, g, b) => {
            let mut s = String::new();
            let _ = write!(s, "{ext};2;{r};{g};{b}");
            params.push(s);
        }
    }
}

fn sgr_sequence(style: Style, tier: TerminalColorTier) -> Option<String> {
    if tier == TerminalColorTier::NoColor {
        return None;
    }

    let mut params = Vec::new();
    push_modifier_params(style.add_modifier, &mut params);

    if let Some(fg) = style.fg {
        let q = quantize_color(fg, tier);
        if q != Color::Reset {
            push_color_param(q, false, &mut params);
        }
    }
    if let Some(bg) = style.bg {
        let q = quantize_color(bg, tier);
        if q != Color::Reset {
            push_color_param(q, true, &mut params);
        }
    }

    if params.is_empty() {
        None
    } else {
        Some(format!("\x1b[{}m", params.join(";")))
    }
}

/// Serializes Ratatui [`Line`] slices to `writer` using ANSI SGR escape sequences quantized
/// to `tier`, followed by `\n` after each line.
///
/// When `tier == TerminalColorTier::NoColor`, writes strictly plain text with **zero**
/// ESC (`\x1b`) bytes.
pub fn write_lines_ansi<W: Write>(
    writer: &mut W,
    lines: &[Line<'_>],
    tier: TerminalColorTier,
) -> io::Result<()> {
    for line in lines {
        for span in &line.spans {
            if span.content.is_empty() {
                continue;
            }
            if tier == TerminalColorTier::NoColor {
                writer.write_all(span.content.as_bytes())?;
            } else {
                let effective = line.style.patch(span.style);
                if let Some(sgr) = sgr_sequence(effective, tier) {
                    writer.write_all(sgr.as_bytes())?;
                    writer.write_all(span.content.as_bytes())?;
                    writer.write_all(b"\x1b[0m")?;
                } else {
                    writer.write_all(span.content.as_bytes())?;
                }
            }
        }
        writer.write_all(b"\n")?;
    }
    Ok(())
}

/// Convenience wrapper converting Ratatui [`Line`] slices into an ANSI SGR [`String`].
#[must_use]
pub fn lines_to_ansi_string(lines: &[Line<'_>], tier: TerminalColorTier) -> String {
    let mut buf = Vec::new();
    let _ = write_lines_ansi(&mut buf, lines, tier);
    String::from_utf8(buf).unwrap_or_default()
}

fn resolve_pager_tokens(pager_env: Option<&str>) -> Option<Vec<String>> {
    if let Some(val) = pager_env.map(str::trim).filter(|s| !s.is_empty()) {
        let tokens = split_command_line(val);
        if !tokens.is_empty() {
            return Some(tokens);
        }
    }
    #[cfg(unix)]
    {
        Some(vec!["less".to_string(), "-FRX".to_string()])
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn write_lines_to_stdout(lines: &[Line<'_>], tier: TerminalColorTier) -> io::Result<()> {
    let stdout = io::stdout();
    let mut handle = stdout.lock();
    match write_lines_ansi(&mut handle, lines, tier).and_then(|()| handle.flush()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err),
    }
}

/// Prints `lines` to stdout directly (`use_pager == false`) or pipes them through `$PAGER`
/// (`use_pager == true`, defaulting to `less -FRX` on Unix and gracefully falling back to
/// direct stdout if no pager is configured or the pager binary cannot spawn).
///
/// Ignores [`io::ErrorKind::BrokenPipe`] cleanly when the user quits the pager early.
pub fn print_lines_with_pager(
    lines: &[Line<'_>],
    tier: TerminalColorTier,
    use_pager: bool,
) -> io::Result<()> {
    if !use_pager {
        return write_lines_to_stdout(lines, tier);
    }

    let pager_env = std::env::var("PAGER").ok();
    let Some(tokens) = resolve_pager_tokens(pager_env.as_deref()) else {
        return write_lines_to_stdout(lines, tier);
    };
    let Some((program, args)) = tokens.split_first() else {
        return write_lines_to_stdout(lines, tier);
    };

    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
    else {
        return write_lines_to_stdout(lines, tier);
    };

    if let Some(mut stdin) = child.stdin.take() {
        let write_res = write_lines_ansi(&mut stdin, lines, tier).and_then(|()| stdin.flush());
        drop(stdin);
        if let Err(err) = write_res {
            if err.kind() != io::ErrorKind::BrokenPipe {
                let _ = child.wait();
                return Err(err);
            }
        }
    }

    let _ = child.wait();
    Ok(())
}

#[cfg(test)]
mod tests {
    use ratatui::text::Span;

    use super::*;

    #[test]
    fn no_color_tier_emits_zero_escape_bytes() {
        let lines = vec![
            Line::from(vec![
                Span::styled(
                    "Heading",
                    Style::default()
                        .fg(Color::Rgb(26, 115, 232))
                        .bg(Color::Rgb(240, 244, 255))
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                ),
                Span::raw(" plain "),
                Span::styled("warn", Style::default().fg(Color::Yellow)),
            ]),
            Line::default(),
            Line::from("한글 텍스트"),
        ];

        let rendered = lines_to_ansi_string(&lines, TerminalColorTier::NoColor);
        assert!(
            !rendered.as_bytes().contains(&0x1b),
            "NoColor output must contain zero ESC bytes: {rendered:?}"
        );
        assert_eq!(rendered, "Heading plain warn\n\n한글 텍스트\n");
    }

    #[test]
    fn truecolor_ansi256_and_ansi16_emit_tier_appropriate_sgr_sequences() {
        let styled_line = Line::from(vec![
            Span::styled(
                "Accent",
                Style::default()
                    .fg(Color::Rgb(26, 115, 232))
                    .bg(Color::Rgb(18, 24, 38))
                    .add_modifier(Modifier::BOLD | Modifier::ITALIC | Modifier::UNDERLINED),
            ),
            Span::raw(" plain"),
            Span::styled("", Style::default().fg(Color::Red)),
        ]);

        // TrueColor: emits 38;2;r;g;b, 48;2;r;g;b, modifiers 1;3;4, and resets cleanly.
        let tc = lines_to_ansi_string(
            std::slice::from_ref(&styled_line),
            TerminalColorTier::TrueColor,
        );
        assert_eq!(
            tc,
            "\x1b[1;3;4;38;2;26;115;232;48;2;18;24;38mAccent\x1b[0m plain\n"
        );

        // Ansi256: quantizes RGB to 38;5;idx and 48;5;idx with zero 38;2; / 48;2; codes.
        let a256 = lines_to_ansi_string(
            std::slice::from_ref(&styled_line),
            TerminalColorTier::Ansi256,
        );
        assert!(a256.contains("38;5;"), "a256: {a256:?}");
        assert!(a256.contains("48;5;"), "a256: {a256:?}");
        assert!(!a256.contains("38;2;"), "a256 must not leak RGB: {a256:?}");
        assert!(!a256.contains("48;2;"), "a256 must not leak RGB: {a256:?}");
        assert!(a256.ends_with(" plain\n"));

        // Ansi16: quantizes to standard 16-color SGR codes only (no 38;2; or 38;5;).
        let a16 = lines_to_ansi_string(
            std::slice::from_ref(&styled_line),
            TerminalColorTier::Ansi16,
        );
        assert!(!a16.contains("38;2;"), "a16 must not leak RGB: {a16:?}");
        assert!(!a16.contains("38;5;"), "a16 must not leak 256: {a16:?}");
        assert!(!a16.contains("48;2;"), "a16 must not leak RGB: {a16:?}");
        assert!(!a16.contains("48;5;"), "a16 must not leak 256: {a16:?}");
        assert!(
            a16.contains("\x1b[1;3;4;94;40mAccent\x1b[0m plain\n"),
            "a16: {a16:?}"
        );
    }

    #[test]
    fn line_level_style_patches_child_spans_and_supports_all_modifiers() {
        let line = Line::styled(
            "strike",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::DIM | Modifier::REVERSED | Modifier::CROSSED_OUT),
        );
        let out = lines_to_ansi_string(&[line], TerminalColorTier::Ansi16);
        assert_eq!(out, "\x1b[2;7;9;32mstrike\x1b[0m\n");

        // Plain unstyled line emits zero escape bytes even in TrueColor mode.
        let plain = lines_to_ansi_string(
            &[Line::from("just text"), Line::default()],
            TerminalColorTier::TrueColor,
        );
        assert_eq!(plain, "just text\n\n");
    }

    #[test]
    fn resolve_pager_tokens_parses_env_and_platform_default() {
        assert_eq!(
            resolve_pager_tokens(Some("less -FRX --mouse")),
            Some(vec![
                "less".to_string(),
                "-FRX".to_string(),
                "--mouse".to_string()
            ])
        );
        #[cfg(unix)]
        assert_eq!(
            resolve_pager_tokens(None),
            Some(vec!["less".to_string(), "-FRX".to_string()])
        );
        #[cfg(not(unix))]
        assert_eq!(resolve_pager_tokens(None), None);
    }
}
