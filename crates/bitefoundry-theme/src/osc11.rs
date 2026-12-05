//! Automatic terminal dark/light background detection via OSC 11 probing.
//!
//! When the `osc11` Cargo feature (enabled by default) is active and the current process
//! is attached to an interactive terminal without `NO_COLOR`, [`probe_terminal_brightness`]
//! queries the host terminal's background color using `OSC 11` (via `terminal-colorsaurus`)
//! and classifies its perceptual lightness into [`TerminalBrightness::Dark`] or
//! [`TerminalBrightness::Light`].
//!
//! In non-TTY contexts (CI, pipes, headless tests), when `NO_COLOR` is set, or when the
//! `osc11` feature is disabled, probing immediately returns `None` without emitting escape
//! sequences or blocking.

use std::io::IsTerminal;
use std::sync::OnceLock;
use std::time::Duration;

use crate::builtin::{builtin_theme, is_no_color_env, midnight_dark};
use crate::tokens::ThemeTokens;

/// Default maximum time spent waiting for an OSC 11 background color reply from the terminal.
pub const DEFAULT_OSC11_TIMEOUT: Duration = Duration::from_millis(200);

/// Detected background brightness of the host terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerminalBrightness {
    /// Dark terminal background (perceptual lightness `<= 0.5`).
    Dark,
    /// Light terminal background (perceptual lightness `> 0.5`).
    Light,
}

/// Classifies a 16-bit-per-channel RGB color (`0..=65535`) as dark or light using
/// sRGB Rec. 709 relative luminance converted to CIE `L*` perceptual lightness (`0.0..=1.0`).
///
/// Returns [`TerminalBrightness::Light`] when perceptual lightness is strictly greater than
/// `0.5`, and [`TerminalBrightness::Dark`] otherwise.
pub fn classify_luminance(r: u16, g: u16, b: u16) -> TerminalBrightness {
    let rf = srgb_to_linear(f64::from(r) / f64::from(u16::MAX));
    let gf = srgb_to_linear(f64::from(g) / f64::from(u16::MAX));
    let bf = srgb_to_linear(f64::from(b) / f64::from(u16::MAX));
    // Rec. 709 / sRGB relative luminance Y in [0.0, 1.0].
    let luminance = 0.2126 * rf + 0.7152 * gf + 0.0722 * bf;
    // CIE L* perceptual lightness normalized to [0.0, 1.0].
    let lightness = if luminance <= 216.0 / 24389.0 {
        (luminance * 24389.0 / 27.0) / 100.0
    } else {
        (luminance.cbrt() * 116.0 - 16.0) / 100.0
    };
    if lightness > 0.5 {
        TerminalBrightness::Light
    } else {
        TerminalBrightness::Dark
    }
}

fn srgb_to_linear(channel: f64) -> f64 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// Probes the host terminal's background brightness using an OSC 11 query with `timeout`.
///
/// Immediately returns `None` without writing any escape sequences if:
/// - `NO_COLOR` is set to a non-empty value,
/// - either `stdin` or `stdout` is not a terminal (headless tests, pipes, CI),
/// - the `osc11` Cargo feature is disabled, or
/// - the terminal does not reply before `timeout` elapses.
#[cfg(feature = "osc11")]
pub fn probe_terminal_brightness(timeout: Duration) -> Option<TerminalBrightness> {
    if is_no_color_env() || !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return None;
    }
    let mut options = terminal_colorsaurus::QueryOptions::default();
    options.timeout = timeout;
    let bg = terminal_colorsaurus::background_color(options).ok()?;
    if bg.perceived_lightness() > 0.5 {
        Some(TerminalBrightness::Light)
    } else {
        Some(TerminalBrightness::Dark)
    }
}

/// Probes the host terminal's background brightness using an OSC 11 query with `timeout`.
///
/// Always returns `None` when compiled without the `osc11` Cargo feature.
#[cfg(not(feature = "osc11"))]
pub fn probe_terminal_brightness(_timeout: Duration) -> Option<TerminalBrightness> {
    if is_no_color_env() || !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return None;
    }
    None
}

/// [`probe_terminal_brightness`] with [`DEFAULT_OSC11_TIMEOUT`], probed once per process.
///
/// `"editorial-auto"` resolves through this, so resolving it again (theme preview, catalog
/// lookups) never blocks on the terminal a second time.
pub(crate) fn cached_terminal_brightness() -> Option<TerminalBrightness> {
    static BRIGHTNESS: OnceLock<Option<TerminalBrightness>> = OnceLock::new();
    *BRIGHTNESS.get_or_init(|| probe_terminal_brightness(DEFAULT_OSC11_TIMEOUT))
}

/// Selects `light_id` when `brightness` is `Some(TerminalBrightness::Light)`,
/// otherwise selects `dark_id`.
pub fn resolve_auto_theme_id<'a>(
    brightness: Option<TerminalBrightness>,
    dark_id: &'a str,
    light_id: &'a str,
) -> &'a str {
    match brightness {
        Some(TerminalBrightness::Light) => light_id,
        Some(TerminalBrightness::Dark) | None => dark_id,
    }
}

/// Probes the host terminal's brightness within [`DEFAULT_OSC11_TIMEOUT`] and resolves
/// `light_id` on light terminals or `dark_id` on dark/unprobed terminals.
///
/// Falls back to [`midnight_dark`] if neither theme ID matches a built-in theme.
pub fn resolve_auto_theme(dark_id: &str, light_id: &str) -> ThemeTokens {
    let brightness = probe_terminal_brightness(DEFAULT_OSC11_TIMEOUT);
    let chosen_id = resolve_auto_theme_id(brightness, dark_id, light_id);
    builtin_theme(chosen_id)
        .or_else(|| builtin_theme(dark_id))
        .unwrap_or_else(midnight_dark)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb8_to_16(r: u8, g: u8, b: u8) -> (u16, u16, u16) {
        (u16::from(r) * 257, u16::from(g) * 257, u16::from(b) * 257)
    }

    #[test]
    fn classify_luminance_distinguishes_dark_and_light_backgrounds() {
        // Pure black and pure white
        assert_eq!(classify_luminance(0, 0, 0), TerminalBrightness::Dark);
        assert_eq!(
            classify_luminance(u16::MAX, u16::MAX, u16::MAX),
            TerminalBrightness::Light
        );

        // Mid-dark backgrounds
        for (r, g, b) in [(0x1e, 0x1e, 0x2e), (0x28, 0x2c, 0x34), (0x55, 0x55, 0x55)] {
            let (r16, g16, b16) = rgb8_to_16(r, g, b);
            assert_eq!(
                classify_luminance(r16, g16, b16),
                TerminalBrightness::Dark,
                "expected #{r:02x}{g:02x}{b:02x} to be Dark"
            );
        }

        // Mid-light backgrounds
        for (r, g, b) in [(0x99, 0x99, 0x99), (0xcc, 0xcc, 0xcc), (0xe4, 0xe4, 0xe4)] {
            let (r16, g16, b16) = rgb8_to_16(r, g, b);
            assert_eq!(
                classify_luminance(r16, g16, b16),
                TerminalBrightness::Light,
                "expected #{r:02x}{g:02x}{b:02x} to be Light"
            );
        }

        // Solarized Dark (#002b36) and Solarized Light (#fdf6e3)
        let (sdr, sdg, sdb) = rgb8_to_16(0x00, 0x2b, 0x36);
        assert_eq!(classify_luminance(sdr, sdg, sdb), TerminalBrightness::Dark);

        let (slr, slg, slb) = rgb8_to_16(0xfd, 0xf6, 0xe3);
        assert_eq!(classify_luminance(slr, slg, slb), TerminalBrightness::Light);
    }

    #[cfg(feature = "osc11")]
    #[test]
    fn classify_luminance_matches_terminal_colorsaurus_perceived_lightness() {
        let samples = [
            (0x00, 0x00, 0x00),
            (0xff, 0xff, 0xff),
            (0x1e, 0x1e, 0x2e),
            (0x55, 0x55, 0x55),
            (0x99, 0x99, 0x99),
            (0xe4, 0xe4, 0xe4),
            (0x00, 0x2b, 0x36),
            (0xfd, 0xf6, 0xe3),
        ];
        for (r, g, b) in samples {
            let (r16, g16, b16) = rgb8_to_16(r, g, b);
            let tc_color = terminal_colorsaurus::Color::rgb(r16, g16, b16);
            let expected = if tc_color.perceived_lightness() > 0.5 {
                TerminalBrightness::Light
            } else {
                TerminalBrightness::Dark
            };
            assert_eq!(
                classify_luminance(r16, g16, b16),
                expected,
                "mismatch for #{r:02x}{g:02x}{b:02x}"
            );
        }
    }

    #[test]
    fn resolve_auto_theme_id_selects_expected_variant() {
        assert_eq!(
            resolve_auto_theme_id(
                Some(TerminalBrightness::Light),
                "editorial-dark",
                "editorial-light"
            ),
            "editorial-light"
        );
        assert_eq!(
            resolve_auto_theme_id(
                Some(TerminalBrightness::Dark),
                "editorial-dark",
                "editorial-light"
            ),
            "editorial-dark"
        );
        assert_eq!(
            resolve_auto_theme_id(None, "editorial-dark", "editorial-light"),
            "editorial-dark"
        );
    }

    #[test]
    fn probe_terminal_brightness_returns_none_in_non_tty_without_blocking() {
        let started = std::time::Instant::now();
        let brightness = probe_terminal_brightness(DEFAULT_OSC11_TIMEOUT);
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            assert_eq!(brightness, None);
            assert!(
                started.elapsed() < Duration::from_millis(100),
                "non-TTY probe should return immediately without waiting for timeout"
            );
        }
    }

    #[test]
    fn resolve_auto_theme_returns_expected_tokens_and_handles_unknown_ids() {
        let tokens = resolve_auto_theme("editorial-dark", "editorial-light");
        if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
            assert_eq!(tokens, crate::builtin::editorial_dark());
        } else {
            assert!(
                tokens == crate::builtin::editorial_dark()
                    || tokens == crate::builtin::editorial_light()
            );
        }

        // Unknown theme IDs fall back gracefully to midnight_dark.
        assert_eq!(
            resolve_auto_theme("unknown-dark", "unknown-light"),
            midnight_dark()
        );
    }
}
