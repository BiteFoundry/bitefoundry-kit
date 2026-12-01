//! Color specification parser supporting `#rrggbb`, `#rgb`, `rgb(r,g,b)`,
//! `indexed(n)` (ANSI 256), and standard ANSI 16 color names, plus dynamic
//! `TrueColor -> Ansi256 -> Ansi16 -> NoColor` quantization.

use std::fmt;

use ratatui_core::style::Color;

use crate::builtin::TerminalColorTier;

const CUBE_LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];

const ANSI16_TABLE: [(Color, (u8, u8, u8)); 16] = [
    (Color::Black, (0, 0, 0)),
    (Color::Red, (170, 0, 0)),
    (Color::Green, (0, 170, 0)),
    (Color::Yellow, (170, 85, 0)),
    (Color::Blue, (0, 0, 170)),
    (Color::Magenta, (170, 0, 170)),
    (Color::Cyan, (0, 170, 170)),
    (Color::Gray, (170, 170, 170)),
    (Color::DarkGray, (85, 85, 85)),
    (Color::LightRed, (255, 85, 85)),
    (Color::LightGreen, (85, 255, 85)),
    (Color::LightYellow, (255, 255, 85)),
    (Color::LightBlue, (85, 85, 255)),
    (Color::LightMagenta, (255, 85, 255)),
    (Color::LightCyan, (85, 255, 255)),
    (Color::White, (255, 255, 255)),
];

/// Error returned when a color string in a theme definition cannot be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorParseError {
    /// Original input value that failed to parse.
    pub input: String,
    /// Human-readable reason for failure.
    pub reason: String,
}

impl ColorParseError {
    fn new(input: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            input: input.into(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for ColorParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid color {:?}: {}", self.input, self.reason)
    }
}

impl std::error::Error for ColorParseError {}

/// Parses a color string into a Ratatui [`Color`].
///
/// Supported formats:
/// - 6-digit hex: `#rrggbb` (case-insensitive)
/// - 3-digit shorthand hex: `#rgb` (expanded to `#rrggbb`)
/// - Functional RGB: `rgb(r, g, b)` where each channel is `0..=255`
/// - Indexed 256-color: `indexed(n)`, `ansi(n)`, or `color(n)` where `n` is `0..=255`
/// - Named ANSI colors & reset (case-, hyphen-, underscore-, and space-insensitive):
///   `reset`, `default`, `none`, `black`, `red`, `green`, `yellow`, `blue`, `magenta`,
///   `purple`, `cyan`, `gray`/`grey`, `darkgray`/`bright_black`, `light_red`/`bright_red`,
///   `light_green`/`bright_green`, `light_yellow`/`bright_yellow`, `light_blue`/`bright_blue`,
///   `light_magenta`/`bright_magenta`, `light_cyan`/`bright_cyan`, `white`/`bright_white`.
pub fn parse_color(input: &str) -> Result<Color, ColorParseError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ColorParseError::new(input, "color string is empty"));
    }

    if let Some(hex) = trimmed.strip_prefix('#') {
        return parse_hex(trimmed, hex);
    }

    let lower = trimmed.to_ascii_lowercase();

    if let Some(inner) = strip_func(&lower, "rgb") {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() != 3 {
            return Err(ColorParseError::new(
                input,
                "rgb() expects exactly 3 comma-separated channels",
            ));
        }
        let r = parse_u8(input, parts[0])?;
        let g = parse_u8(input, parts[1])?;
        let b = parse_u8(input, parts[2])?;
        return Ok(Color::Rgb(r, g, b));
    }

    if let Some(inner) = strip_func(&lower, "indexed")
        .or_else(|| strip_func(&lower, "ansi"))
        .or_else(|| strip_func(&lower, "color"))
    {
        let idx = parse_u8(input, inner.trim())?;
        return Ok(Color::Indexed(idx));
    }

    let key: String = lower
        .chars()
        .filter(|c| !matches!(c, '_' | '-' | ' '))
        .collect();

    match key.as_str() {
        "reset" | "default" | "none" | "transparent" | "inherit" => Ok(Color::Reset),
        "black" => Ok(Color::Black),
        "red" => Ok(Color::Red),
        "green" => Ok(Color::Green),
        "yellow" => Ok(Color::Yellow),
        "blue" => Ok(Color::Blue),
        "magenta" | "purple" => Ok(Color::Magenta),
        "cyan" => Ok(Color::Cyan),
        "gray" | "grey" => Ok(Color::Gray),
        "darkgray" | "darkgrey" | "brightblack" | "lightblack" => Ok(Color::DarkGray),
        "lightred" | "brightred" => Ok(Color::LightRed),
        "lightgreen" | "brightgreen" => Ok(Color::LightGreen),
        "lightyellow" | "brightyellow" => Ok(Color::LightYellow),
        "lightblue" | "brightblue" => Ok(Color::LightBlue),
        "lightmagenta" | "brightmagenta" | "lightpurple" | "brightpurple" => {
            Ok(Color::LightMagenta)
        }
        "lightcyan" | "brightcyan" => Ok(Color::LightCyan),
        "white" | "brightwhite" | "lightwhite" => Ok(Color::White),
        _ => Err(ColorParseError::new(
            input,
            "expected #rrggbb, #rgb, rgb(r,g,b), indexed(n), or ANSI color name",
        )),
    }
}

fn parse_hex(original: &str, hex: &str) -> Result<Color, ColorParseError> {
    match hex.len() {
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16)
                .map_err(|_| ColorParseError::new(original, "invalid red hex component"))?;
            let g = u8::from_str_radix(&hex[2..4], 16)
                .map_err(|_| ColorParseError::new(original, "invalid green hex component"))?;
            let b = u8::from_str_radix(&hex[4..6], 16)
                .map_err(|_| ColorParseError::new(original, "invalid blue hex component"))?;
            Ok(Color::Rgb(r, g, b))
        }
        3 => {
            let r = parse_hex_nibble(original, &hex[0..1])?;
            let g = parse_hex_nibble(original, &hex[1..2])?;
            let b = parse_hex_nibble(original, &hex[2..3])?;
            Ok(Color::Rgb(r, g, b))
        }
        _ => Err(ColorParseError::new(
            original,
            "hex color must have 3 or 6 hex digits",
        )),
    }
}

fn parse_hex_nibble(original: &str, nibble: &str) -> Result<u8, ColorParseError> {
    let val = u8::from_str_radix(nibble, 16)
        .map_err(|_| ColorParseError::new(original, "invalid hex digit"))?;
    Ok(val * 17)
}

fn strip_func<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    s.strip_prefix(name)
        .and_then(|rest| rest.trim_start().strip_prefix('('))
        .and_then(|rest| rest.strip_suffix(')'))
}

fn parse_u8(original: &str, part: &str) -> Result<u8, ColorParseError> {
    part.parse::<u8>().map_err(|_| {
        ColorParseError::new(original, format!("expected 0..=255 integer, got {part:?}"))
    })
}

/// Quantizes a Ratatui [`Color`] down to the target [`TerminalColorTier`].
///
/// - [`TerminalColorTier::TrueColor`]: returns `color` unchanged.
/// - [`TerminalColorTier::Ansi256`]: maps `Color::Rgb(r, g, b)` to the nearest
///   xterm 6×6×6 color cube slot (`16..=231`) or 24-step grayscale ramp slot
///   (`232..=255`); leaves `Color::Reset`, `Color::Indexed(_)`, and named ANSI
///   colors untouched.
/// - [`TerminalColorTier::Ansi16`]: maps `Color::Rgb` and `Color::Indexed` to
///   the nearest standard ANSI 16 color (`Black`..`White`); preserves
///   `Color::Reset` and already-named ANSI 16 colors.
/// - [`TerminalColorTier::NoColor`]: always returns `Color::Reset`.
pub fn quantize_color(color: Color, tier: TerminalColorTier) -> Color {
    match tier {
        TerminalColorTier::TrueColor => color,
        TerminalColorTier::NoColor => Color::Reset,
        TerminalColorTier::Ansi256 => match color {
            Color::Rgb(r, g, b) => Color::Indexed(rgb_to_ansi256(r, g, b)),
            other => other,
        },
        TerminalColorTier::Ansi16 => match color {
            Color::Reset => Color::Reset,
            Color::Rgb(r, g, b) => rgb_to_ansi16(r, g, b),
            Color::Indexed(idx) if idx < 16 => ANSI16_TABLE[usize::from(idx)].0,
            Color::Indexed(idx) => {
                let (r, g, b) = indexed_to_rgb(idx);
                rgb_to_ansi16(r, g, b)
            }
            other => other,
        },
    }
}

/// Converts any concrete Ratatui [`Color`] (except `Color::Reset`) to an approximate
/// 8-bit `(r, g, b)` triple for luminance classification and quantization.
pub(crate) fn color_to_rgb(color: Color) -> Option<(u8, u8, u8)> {
    match color {
        Color::Reset => None,
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Indexed(idx) => Some(indexed_to_rgb(idx)),
        other => ANSI16_TABLE
            .iter()
            .find(|(c, _)| *c == other)
            .map(|(_, rgb)| *rgb),
    }
}

fn indexed_to_rgb(idx: u8) -> (u8, u8, u8) {
    if idx < 16 {
        return ANSI16_TABLE[usize::from(idx)].1;
    }
    if idx >= 232 {
        let level = 8 + (idx - 232) * 10;
        return (level, level, level);
    }
    let n = idx - 16;
    let r = CUBE_LEVELS[usize::from(n / 36)];
    let g = CUBE_LEVELS[usize::from((n % 36) / 6)];
    let b = CUBE_LEVELS[usize::from(n % 6)];
    (r, g, b)
}

fn nearest_cube_idx(v: u8) -> u8 {
    let mut best_i = 0u8;
    let mut best_d = u32::MAX;
    for (i, &lvl) in CUBE_LEVELS.iter().enumerate() {
        let d = (i32::from(v) - i32::from(lvl)).unsigned_abs();
        if d < best_d {
            best_d = d;
            best_i = i as u8;
        }
    }
    best_i
}

fn rgb_dist_sq(a: (u8, u8, u8), b: (u8, u8, u8)) -> u32 {
    let dr = i32::from(a.0) - i32::from(b.0);
    let dg = i32::from(a.1) - i32::from(b.1);
    let db = i32::from(a.2) - i32::from(b.2);
    (dr * dr + dg * dg + db * db) as u32
}

fn rgb_to_ansi256(r: u8, g: u8, b: u8) -> u8 {
    let ri = nearest_cube_idx(r);
    let gi = nearest_cube_idx(g);
    let bi = nearest_cube_idx(b);
    let cube_idx = 16 + 36 * ri + 6 * gi + bi;
    let cube_rgb = (
        CUBE_LEVELS[usize::from(ri)],
        CUBE_LEVELS[usize::from(gi)],
        CUBE_LEVELS[usize::from(bi)],
    );
    let cube_dist = rgb_dist_sq((r, g, b), cube_rgb);

    let mut best_gray_idx = 232u8;
    let mut best_gray_dist = u32::MAX;
    for step in 0..24u8 {
        let lvl = 8 + step * 10;
        let dist = rgb_dist_sq((r, g, b), (lvl, lvl, lvl));
        if dist < best_gray_dist {
            best_gray_dist = dist;
            best_gray_idx = 232 + step;
        }
    }

    if best_gray_dist < cube_dist {
        best_gray_idx
    } else {
        cube_idx
    }
}

fn rgb_to_ansi16(r: u8, g: u8, b: u8) -> Color {
    let mut best_color = Color::White;
    let mut best_dist = u32::MAX;
    for &(candidate, rgb) in &ANSI16_TABLE {
        let dist = rgb_dist_sq((r, g, b), rgb);
        if dist < best_dist {
            best_dist = dist;
            best_color = candidate;
        }
    }
    best_color
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_colors() {
        assert_eq!(parse_color("#a78bfa").unwrap(), Color::Rgb(167, 139, 250));
        assert_eq!(parse_color("#131318").unwrap(), Color::Rgb(19, 19, 24));
        assert_eq!(parse_color("  #FF00AA ").unwrap(), Color::Rgb(255, 0, 170));
        assert_eq!(parse_color("#f80").unwrap(), Color::Rgb(255, 136, 0));
    }

    #[test]
    fn parses_functional_rgb_and_indexed() {
        assert_eq!(
            parse_color("rgb(122, 162, 247)").unwrap(),
            Color::Rgb(122, 162, 247)
        );
        assert_eq!(parse_color("indexed(240)").unwrap(), Color::Indexed(240));
        assert_eq!(parse_color("ANSI(111)").unwrap(), Color::Indexed(111));
        assert_eq!(parse_color("color(0)").unwrap(), Color::Indexed(0));
    }

    #[test]
    fn parses_ansi_names_and_reset() {
        assert_eq!(parse_color("reset").unwrap(), Color::Reset);
        assert_eq!(parse_color("default").unwrap(), Color::Reset);
        assert_eq!(parse_color("red").unwrap(), Color::Red);
        assert_eq!(parse_color("bright_blue").unwrap(), Color::LightBlue);
        assert_eq!(parse_color("light-cyan").unwrap(), Color::LightCyan);
        assert_eq!(parse_color("DarkGray").unwrap(), Color::DarkGray);
        assert_eq!(parse_color("bright-black").unwrap(), Color::DarkGray);
        assert_eq!(parse_color("purple").unwrap(), Color::Magenta);
    }

    #[test]
    fn rejects_invalid_colors() {
        assert!(parse_color("").is_err());
        assert!(parse_color("#12345").is_err());
        assert!(parse_color("#zzzzzz").is_err());
        assert!(parse_color("indexed(256)").is_err());
        assert!(parse_color("rgb(1, 2)").is_err());
        assert!(parse_color("chartreuse-sparkle").is_err());
    }

    #[test]
    fn quantize_color_handles_all_four_terminal_tiers() {
        let blue = Color::Rgb(26, 115, 232);
        let neutral_dark = Color::Rgb(28, 30, 36);
        let mid_gray = Color::Rgb(140, 140, 140);

        // TrueColor: exact passthrough
        assert_eq!(quantize_color(blue, TerminalColorTier::TrueColor), blue);
        assert_eq!(
            quantize_color(Color::Reset, TerminalColorTier::TrueColor),
            Color::Reset
        );

        // Ansi256: RGB maps to xterm 6x6x6 cube (16..=231) or 24-step gray ramp (232..=255)
        assert_eq!(
            quantize_color(Color::Rgb(0, 0, 0), TerminalColorTier::Ansi256),
            Color::Indexed(16)
        );
        assert_eq!(
            quantize_color(Color::Rgb(255, 255, 255), TerminalColorTier::Ansi256),
            Color::Indexed(231)
        );
        assert_eq!(
            quantize_color(Color::Rgb(255, 0, 0), TerminalColorTier::Ansi256),
            Color::Indexed(196)
        );
        assert_eq!(
            quantize_color(blue, TerminalColorTier::Ansi256),
            Color::Indexed(26)
        );
        assert_eq!(
            quantize_color(neutral_dark, TerminalColorTier::Ansi256),
            Color::Indexed(234)
        );
        assert_eq!(
            quantize_color(mid_gray, TerminalColorTier::Ansi256),
            Color::Indexed(245)
        );
        assert_eq!(
            quantize_color(Color::Reset, TerminalColorTier::Ansi256),
            Color::Reset
        );
        assert_eq!(
            quantize_color(Color::Indexed(111), TerminalColorTier::Ansi256),
            Color::Indexed(111)
        );

        // Ansi16: RGB & Indexed map to nearest standard ANSI 16 color
        assert_eq!(
            quantize_color(Color::Rgb(0, 0, 0), TerminalColorTier::Ansi16),
            Color::Black
        );
        assert_eq!(
            quantize_color(Color::Rgb(255, 255, 255), TerminalColorTier::Ansi16),
            Color::White
        );
        assert_eq!(
            quantize_color(Color::Rgb(250, 70, 70), TerminalColorTier::Ansi16),
            Color::LightRed
        );
        assert_eq!(
            quantize_color(blue, TerminalColorTier::Ansi16),
            Color::LightBlue
        );
        assert_eq!(
            quantize_color(Color::Indexed(234), TerminalColorTier::Ansi16),
            Color::Black
        );
        assert_eq!(
            quantize_color(Color::Indexed(12), TerminalColorTier::Ansi16),
            Color::LightBlue
        );
        assert_eq!(
            quantize_color(Color::Reset, TerminalColorTier::Ansi16),
            Color::Reset
        );
        assert_eq!(
            quantize_color(Color::Cyan, TerminalColorTier::Ansi16),
            Color::Cyan
        );

        // NoColor: always Color::Reset
        assert_eq!(
            quantize_color(blue, TerminalColorTier::NoColor),
            Color::Reset
        );
        assert_eq!(
            quantize_color(Color::Indexed(111), TerminalColorTier::NoColor),
            Color::Reset
        );
        assert_eq!(
            quantize_color(Color::Cyan, TerminalColorTier::NoColor),
            Color::Reset
        );
    }
}
