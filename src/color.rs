//! Color specification parser supporting `#rrggbb`, `#rgb`, `rgb(r,g,b)`,
//! `indexed(n)` (ANSI 256), and standard ANSI 16 color names.

use std::fmt;

use ratatui::style::Color;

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
}
