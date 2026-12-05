//! 16 curated built-in themes, terminal capability fallbacks (`ansi256`, `ansi16`, `no-color`),
//! and canonical theme ID normalization & alias resolution.

use ratatui_core::style::Color;

use crate::loader::{ThemeEntry, ThemeSource};
use crate::tokens::ThemeTokens;

/// Canonical metadata for a built-in curated theme.
#[derive(Debug, Clone, Copy)]
pub struct BuiltinThemeSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub builder: fn() -> ThemeTokens,
}

/// Ordered list of all 16 curated built-in themes displayed in the Theme Picker.
pub const BUILTIN_THEMES: &[BuiltinThemeSpec] = &[
    BuiltinThemeSpec {
        id: "default",
        label: "Default (Terminal)",
        builder: terminal_default,
    },
    BuiltinThemeSpec {
        id: "midnight-dark",
        label: "Midnight Dark",
        builder: midnight_dark,
    },
    BuiltinThemeSpec {
        id: "obsidian-dark",
        label: "Obsidian Dark",
        builder: obsidian_dark,
    },
    BuiltinThemeSpec {
        id: "daylight-light",
        label: "Daylight Light",
        builder: daylight_light,
    },
    BuiltinThemeSpec {
        id: "warm-paper",
        label: "Warm Paper",
        builder: warm_paper,
    },
    BuiltinThemeSpec {
        id: "catppuccin-mocha",
        label: "Catppuccin Mocha",
        builder: catppuccin_mocha,
    },
    BuiltinThemeSpec {
        id: "catppuccin-latte",
        label: "Catppuccin Latte",
        builder: catppuccin_latte,
    },
    BuiltinThemeSpec {
        id: "tokyo-night",
        label: "Tokyo Night",
        builder: tokyo_night,
    },
    BuiltinThemeSpec {
        id: "gruvbox-dark",
        label: "Gruvbox Dark",
        builder: gruvbox_dark,
    },
    BuiltinThemeSpec {
        id: "gruvbox-light",
        label: "Gruvbox Light",
        builder: gruvbox_light,
    },
    BuiltinThemeSpec {
        id: "nord",
        label: "Nord",
        builder: nord,
    },
    BuiltinThemeSpec {
        id: "dracula",
        label: "Dracula",
        builder: dracula,
    },
    BuiltinThemeSpec {
        id: "everforest-dark",
        label: "Everforest Dark",
        builder: everforest_dark,
    },
    BuiltinThemeSpec {
        id: "rose-pine",
        label: "Rosé Pine",
        builder: rose_pine,
    },
    BuiltinThemeSpec {
        id: "editorial-dark",
        label: "Editorial Dark",
        builder: editorial_dark,
    },
    BuiltinThemeSpec {
        id: "editorial-light",
        label: "Editorial Light",
        builder: editorial_light,
    },
];

/// Normalizes a theme identifier to lowercase kebab-case (underscore- and space-insensitive).
pub fn normalize_theme_id(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_dash = true;
    for ch in name.trim().chars() {
        if ch == '_' || ch == '-' || ch.is_whitespace() {
            if !last_dash {
                out.push('-');
                last_dash = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                // Fold accented é -> e so "Rosé Pine" normalizes to "rose-pine".
                out.push(if lc == 'é' { 'e' } else { lc });
            }
            last_dash = false;
        }
    }
    if out.ends_with('-') {
        out.pop();
    }
    out
}

/// Resolves common theme aliases (case-, underscore-, and hyphen-insensitive) to canonical IDs.
pub fn resolve_builtin_alias(name: &str) -> String {
    let norm = normalize_theme_id(name);
    match norm.as_str() {
        "default" | "terminal" | "inherit" | "terminal-inherit" | "default-terminal" => {
            "default".to_string()
        }
        "dark" | "midnight" | "midnight-dark" | "clean-dark" => "midnight-dark".to_string(),
        "obsidian" | "obsidian-dark" => "obsidian-dark".to_string(),
        "light" | "daylight" | "daylight-light" => "daylight-light".to_string(),
        "paper" | "warm-paper" => "warm-paper".to_string(),
        "catppuccin" | "catppuccin-mocha" | "mocha" => "catppuccin-mocha".to_string(),
        "catppuccin-latte" | "latte" => "catppuccin-latte".to_string(),
        "tokyo" | "tokyo-night" | "tokyonight" => "tokyo-night".to_string(),
        "gruvbox" | "gruvbox-dark" => "gruvbox-dark".to_string(),
        "gruvbox-light" => "gruvbox-light".to_string(),
        "nord" => "nord".to_string(),
        "dracula" => "dracula".to_string(),
        "everforest" | "everforest-dark" => "everforest-dark".to_string(),
        "rose-pine" | "rosepine" => "rose-pine".to_string(),
        "editorial" | "editorial-dark" => "editorial-dark".to_string(),
        "editorial-light" => "editorial-light".to_string(),
        "editorial-auto" | "editorialauto" => "editorial-auto".to_string(),
        "ansi256" | "ansi-256" | "256" => "ansi256".to_string(),
        "ansi16" | "ansi-16" | "16" => "ansi16".to_string(),
        "no-color" | "nocolor" | "mono" | "monochrome" => "no-color".to_string(),
        _ => norm,
    }
}

/// Returns all 16 curated built-in themes as [`ThemeEntry`] values in curated display order.
pub fn builtin_entries() -> Vec<ThemeEntry> {
    BUILTIN_THEMES
        .iter()
        .map(|spec| {
            let tokens = (spec.builder)();
            ThemeEntry {
                id: spec.id.to_string(),
                label: spec.label.to_string(),
                is_light: tokens.is_light,
                source: ThemeSource::Builtin,
                tokens,
            }
        })
        .collect()
}

/// Resolves a built-in theme (any of the 16 curated themes, `"editorial-auto"`,
/// terminal fallbacks `ansi256`/`ansi16`/`no-color`, or their aliases) by name.
///
/// `"editorial-auto"` probes the terminal background once per process and reuses the result.
pub fn builtin_theme(name: &str) -> Option<ThemeTokens> {
    let canonical = resolve_builtin_alias(name);
    match canonical.as_str() {
        "ansi256" => return Some(ansi256()),
        "ansi16" => return Some(ansi16()),
        "no-color" => return Some(no_color()),
        "editorial-auto" => {
            return Some(match crate::osc11::cached_terminal_brightness() {
                Some(crate::osc11::TerminalBrightness::Light) => editorial_light(),
                Some(crate::osc11::TerminalBrightness::Dark) | None => editorial_dark(),
            });
        }
        _ => {}
    }
    BUILTIN_THEMES
        .iter()
        .find(|spec| spec.id == canonical)
        .map(|spec| (spec.builder)())
}

/// Detected terminal color capability tier used by `Auto` theme selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TerminalColorTier {
    /// 24-bit RGB truecolor (`COLORTERM=truecolor|24bit`, Windows Terminal, or Windows console).
    TrueColor,
    /// 256-color indexed palette (`TERM=*256color*` or unset `TERM`).
    Ansi256,
    /// Basic 16-color ANSI terminal.
    Ansi16,
    /// Monochrome mode (`NO_COLOR` non-empty or `TERM=dumb`).
    NoColor,
}

/// Returns `true` when the `NO_COLOR` environment variable is set to a non-empty value.
pub fn is_no_color_env() -> bool {
    std::env::var("NO_COLOR").is_ok_and(|v| !v.trim().is_empty())
}

/// Pure, environment-free terminal color tier detection.
///
/// Mirrors [`detect_terminal_tier`] while accepting explicit inputs for deterministic unit tests.
pub fn detect_terminal_tier_from(
    no_color_env: bool,
    colorterm: &str,
    term: &str,
    wt_session: bool,
) -> TerminalColorTier {
    if no_color_env {
        return TerminalColorTier::NoColor;
    }
    let ct = colorterm.to_ascii_lowercase();
    if ct.contains("truecolor") || ct.contains("24bit") {
        return TerminalColorTier::TrueColor;
    }
    let t = term.to_ascii_lowercase();
    if t == "dumb" {
        return TerminalColorTier::NoColor;
    }
    if t.contains("256color") {
        return TerminalColorTier::Ansi256;
    }
    if cfg!(windows) || wt_session {
        return TerminalColorTier::TrueColor;
    }
    if t.is_empty() {
        TerminalColorTier::Ansi256
    } else {
        TerminalColorTier::Ansi16
    }
}

/// Detects the active terminal's color capability tier from `NO_COLOR`, `COLORTERM`, `TERM`,
/// and `WT_SESSION`.
pub fn detect_terminal_tier() -> TerminalColorTier {
    let colorterm = std::env::var("COLORTERM").unwrap_or_default();
    let term = std::env::var("TERM").unwrap_or_default();
    let wt_session = std::env::var("WT_SESSION").is_ok();
    detect_terminal_tier_from(is_no_color_env(), &colorterm, &term, wt_session)
}

/// Returns a human-readable display label for a built-in theme ID, alias, or terminal mode
/// (`"auto"`, `"ansi256"`, `"ansi16"`, `"no-color"`), falling back to `name` verbatim for
/// custom user theme IDs.
pub fn display_label_for(name: &str) -> String {
    let canonical = resolve_builtin_alias(name);
    if let Some(spec) = BUILTIN_THEMES.iter().find(|s| s.id == canonical) {
        return spec.label.to_string();
    }
    match canonical.as_str() {
        "auto" => "Auto".to_string(),
        "editorial-auto" => "Editorial Auto".to_string(),
        "ansi256" => "ANSI 256".to_string(),
        "ansi16" => "ANSI 16".to_string(),
        "no-color" => "No Color".to_string(),
        _ => name.to_string(),
    }
}

/// Detects terminal color capability for `"auto"` mode, using `preferred_truecolor` when
/// truecolor is available (falls back to `midnight-dark` if `preferred_truecolor` is unknown).
pub fn detect_terminal_theme(preferred_truecolor: &str) -> ThemeTokens {
    match detect_terminal_tier() {
        TerminalColorTier::TrueColor => {
            builtin_theme(preferred_truecolor).unwrap_or_else(midnight_dark)
        }
        TerminalColorTier::Ansi256 => ansi256(),
        TerminalColorTier::Ansi16 => ansi16(),
        TerminalColorTier::NoColor => no_color(),
    }
}

/// `default` — **Terminal Inherit**: leaves surfaces and primary foreground as `Color::Reset`
/// so the UI blends natively with any dark, light, or translucent terminal theme.
pub fn terminal_default() -> ThemeTokens {
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Reset,
        bg_sidebar: Color::Reset,
        bg_header: Color::Reset,
        bg_composer: Color::Reset,
        bg_elevated: Color::Reset,
        bg_selected: Color::DarkGray,
        bg_code: Color::Reset,
        bg_card: Color::Reset,
        fg_primary: Color::Reset,
        fg_secondary: Color::Reset,
        fg_muted: Color::DarkGray,
        fg_subtle: Color::DarkGray,
        accent: Color::Blue,
        accent_deep: Color::Blue,
        accent_soft: Color::Cyan,
        success: Color::Green,
        warning: Color::Yellow,
        error: Color::Red,
        info: Color::Cyan,
        code_fg: Color::Yellow,
        tag_fg: Color::Magenta,
        tag_bg: Color::Reset,
        border: Color::DarkGray,
        border_focus: Color::Cyan,
        selection_bg: Color::DarkGray,
        selection_fg: Color::White,
        divider: Color::DarkGray,
        author_palette: [
            Color::Green,
            Color::Yellow,
            Color::Magenta,
            Color::Cyan,
            Color::Red,
            Color::Blue,
            Color::LightGreen,
            Color::LightCyan,
        ],
    }
}

/// `midnight-dark` — BiteFoundry classic dark (shared baseline of `teams`, `outlook`,
/// `atlassian`, `onenote`, and `sharepoint`).
pub fn midnight_dark() -> ThemeTokens {
    let bg_selected = Color::Rgb(42, 48, 72);
    let fg_primary = Color::Rgb(226, 230, 243);
    let fg_muted = Color::Rgb(110, 119, 153);
    let fg_subtle = Color::Rgb(70, 78, 107);
    let accent = Color::Rgb(122, 162, 247);
    let accent_soft = Color::Rgb(137, 221, 255);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(22, 25, 37),
        bg_sidebar: Color::Rgb(27, 30, 43),
        bg_header: Color::Rgb(31, 35, 51),
        bg_composer: Color::Rgb(27, 30, 43),
        bg_elevated: Color::Rgb(37, 42, 61),
        bg_selected,
        bg_code: Color::Rgb(29, 32, 48),
        bg_card: Color::Rgb(30, 34, 50),
        fg_primary,
        fg_secondary: Color::Rgb(169, 177, 208),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(61, 89, 161),
        accent_soft,
        success: Color::Rgb(115, 218, 202),
        warning: Color::Rgb(224, 175, 104),
        error: Color::Rgb(247, 118, 142),
        info: Color::Rgb(76, 154, 255),
        code_fg: Color::Rgb(224, 175, 104),
        tag_fg: Color::Rgb(187, 154, 247),
        tag_bg: Color::Rgb(42, 48, 72),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Rgb(158, 206, 106),
            Color::Rgb(224, 175, 104),
            Color::Rgb(187, 154, 247),
            Color::Rgb(125, 207, 255),
            Color::Rgb(247, 118, 142),
            Color::Rgb(115, 218, 202),
            Color::Rgb(255, 158, 100),
            Color::Rgb(180, 249, 248),
        ],
    }
}

/// 3. `obsidian-dark` — Deep Obsidian (`#131318` canvas with `#a78bfa` / `#7c3aed` violet accent).
pub fn obsidian_dark() -> ThemeTokens {
    let bg_selected = Color::Rgb(42, 36, 66);
    let fg_primary = Color::Rgb(234, 234, 242);
    let fg_muted = Color::Rgb(148, 148, 168);
    let fg_subtle = Color::Rgb(82, 82, 102);
    let accent = Color::Rgb(167, 139, 250);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(19, 19, 24),
        bg_sidebar: Color::Rgb(24, 24, 32),
        bg_header: Color::Rgb(22, 22, 30),
        bg_composer: Color::Rgb(30, 30, 42),
        bg_elevated: Color::Rgb(29, 29, 40),
        bg_selected,
        bg_code: Color::Rgb(28, 28, 38),
        bg_card: Color::Rgb(26, 26, 36),
        fg_primary,
        fg_secondary: Color::Rgb(203, 204, 220),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(124, 58, 237),
        accent_soft: Color::Rgb(196, 181, 253),
        success: Color::Rgb(74, 222, 128),
        warning: Color::Rgb(251, 191, 36),
        error: Color::Rgb(248, 113, 113),
        info: Color::Rgb(96, 165, 250),
        code_fg: Color::Rgb(244, 162, 118),
        tag_fg: Color::Rgb(196, 181, 253),
        tag_bg: Color::Rgb(49, 38, 84),
        border: Color::Rgb(50, 48, 68),
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: Color::Rgb(42, 42, 58),
        author_palette: [
            Color::Rgb(167, 139, 250),
            Color::Rgb(74, 222, 128),
            Color::Rgb(251, 191, 36),
            Color::Rgb(96, 165, 250),
            Color::Rgb(248, 113, 113),
            Color::Rgb(45, 212, 191),
            Color::Rgb(244, 114, 182),
            Color::Rgb(251, 146, 60),
        ],
    }
}

/// 4. `daylight-light` — Crisp cool daylight light theme.
pub fn daylight_light() -> ThemeTokens {
    let bg_selected = Color::Rgb(220, 228, 247);
    let fg_primary = Color::Rgb(30, 36, 51);
    let fg_muted = Color::Rgb(107, 114, 128);
    let fg_subtle = Color::Rgb(203, 213, 225);
    let accent = Color::Rgb(59, 91, 219);
    ThemeTokens {
        is_light: true,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(248, 250, 252),
        bg_sidebar: Color::Rgb(238, 241, 247),
        bg_header: Color::Rgb(228, 232, 242),
        bg_composer: Color::Rgb(255, 255, 255),
        bg_elevated: Color::Rgb(224, 229, 240),
        bg_selected,
        bg_code: Color::Rgb(235, 238, 245),
        bg_card: Color::Rgb(240, 243, 250),
        fg_primary,
        fg_secondary: Color::Rgb(74, 85, 104),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(42, 67, 179),
        accent_soft: Color::Rgb(12, 166, 120),
        success: Color::Rgb(18, 128, 92),
        warning: Color::Rgb(180, 83, 9),
        error: Color::Rgb(201, 42, 42),
        info: Color::Rgb(25, 113, 194),
        code_fg: Color::Rgb(156, 54, 181),
        tag_fg: Color::Rgb(59, 91, 219),
        tag_bg: Color::Rgb(220, 228, 247),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Rgb(43, 138, 62),
            Color::Rgb(180, 83, 9),
            Color::Rgb(103, 65, 217),
            Color::Rgb(25, 113, 194),
            Color::Rgb(201, 42, 42),
            Color::Rgb(12, 133, 153),
            Color::Rgb(217, 72, 15),
            Color::Rgb(95, 61, 196),
        ],
    }
}

/// 5. `warm-paper` — Warm editorial paper light palette (`obsidian` / `notion`).
pub fn warm_paper() -> ThemeTokens {
    let bg_selected = Color::Rgb(237, 233, 254);
    let fg_primary = Color::Rgb(38, 36, 44);
    let fg_muted = Color::Rgb(110, 108, 120);
    let fg_subtle = Color::Rgb(196, 194, 204);
    let accent = Color::Rgb(124, 58, 237);
    ThemeTokens {
        is_light: true,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(252, 251, 248),
        bg_sidebar: Color::Rgb(245, 243, 239),
        bg_header: Color::Rgb(249, 248, 245),
        bg_composer: Color::Rgb(245, 243, 239),
        bg_elevated: Color::Rgb(244, 242, 238),
        bg_selected,
        bg_code: Color::Rgb(240, 238, 234),
        bg_card: Color::Rgb(246, 244, 240),
        fg_primary,
        fg_secondary: Color::Rgb(70, 68, 78),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(91, 33, 182),
        accent_soft: Color::Rgb(139, 92, 246),
        success: Color::Rgb(21, 128, 61),
        warning: Color::Rgb(180, 83, 9),
        error: Color::Rgb(185, 28, 28),
        info: Color::Rgb(29, 78, 216),
        code_fg: Color::Rgb(190, 24, 93),
        tag_fg: Color::Rgb(109, 40, 217),
        tag_bg: Color::Rgb(237, 233, 254),
        border: Color::Rgb(222, 220, 226),
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: Color::Rgb(230, 228, 234),
        author_palette: [
            Color::Rgb(21, 128, 61),
            Color::Rgb(180, 83, 9),
            Color::Rgb(109, 40, 217),
            Color::Rgb(29, 78, 216),
            Color::Rgb(185, 28, 28),
            Color::Rgb(15, 118, 110),
            Color::Rgb(194, 65, 12),
            Color::Rgb(162, 28, 175),
        ],
    }
}

/// 6. `catppuccin-mocha` — Catppuccin Mocha (dark).
pub fn catppuccin_mocha() -> ThemeTokens {
    let bg_selected = Color::Rgb(49, 50, 68);
    let fg_primary = Color::Rgb(205, 214, 244);
    let fg_muted = Color::Rgb(147, 153, 178);
    let fg_subtle = Color::Rgb(88, 91, 112);
    let accent = Color::Rgb(203, 166, 247);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(30, 30, 46),
        bg_sidebar: Color::Rgb(24, 24, 37),
        bg_header: Color::Rgb(36, 39, 58),
        bg_composer: Color::Rgb(49, 50, 68),
        bg_elevated: Color::Rgb(42, 43, 60),
        bg_selected,
        bg_code: Color::Rgb(24, 24, 37),
        bg_card: Color::Rgb(38, 39, 56),
        fg_primary,
        fg_secondary: Color::Rgb(186, 194, 222),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(136, 57, 239),
        accent_soft: Color::Rgb(180, 190, 254),
        success: Color::Rgb(166, 227, 161),
        warning: Color::Rgb(249, 226, 175),
        error: Color::Rgb(243, 139, 168),
        info: Color::Rgb(137, 180, 250),
        code_fg: Color::Rgb(250, 179, 135),
        tag_fg: Color::Rgb(203, 166, 247),
        tag_bg: Color::Rgb(56, 48, 82),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Rgb(166, 227, 161),
            Color::Rgb(249, 226, 175),
            Color::Rgb(203, 166, 247),
            Color::Rgb(137, 180, 250),
            Color::Rgb(243, 139, 168),
            Color::Rgb(148, 226, 213),
            Color::Rgb(250, 179, 135),
            Color::Rgb(137, 220, 235),
        ],
    }
}

/// 7. `catppuccin-latte` — Catppuccin Latte (light).
pub fn catppuccin_latte() -> ThemeTokens {
    let bg_selected = Color::Rgb(204, 208, 218);
    let fg_primary = Color::Rgb(76, 79, 105);
    let fg_muted = Color::Rgb(108, 111, 133);
    let fg_subtle = Color::Rgb(172, 176, 190);
    let accent = Color::Rgb(136, 57, 239);
    ThemeTokens {
        is_light: true,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(239, 241, 245),
        bg_sidebar: Color::Rgb(230, 233, 239),
        bg_header: Color::Rgb(220, 224, 232),
        bg_composer: Color::Rgb(255, 255, 255),
        bg_elevated: Color::Rgb(220, 224, 232),
        bg_selected,
        bg_code: Color::Rgb(230, 233, 239),
        bg_card: Color::Rgb(230, 233, 239),
        fg_primary,
        fg_secondary: Color::Rgb(92, 95, 119),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(114, 135, 253),
        accent_soft: Color::Rgb(30, 102, 245),
        success: Color::Rgb(64, 160, 43),
        warning: Color::Rgb(223, 142, 29),
        error: Color::Rgb(210, 15, 57),
        info: Color::Rgb(30, 102, 245),
        code_fg: Color::Rgb(254, 100, 11),
        tag_fg: Color::Rgb(136, 57, 239),
        tag_bg: Color::Rgb(220, 224, 232),
        border: Color::Rgb(188, 192, 204),
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: Color::Rgb(204, 208, 218),
        author_palette: [
            Color::Rgb(64, 160, 43),
            Color::Rgb(223, 142, 29),
            Color::Rgb(136, 57, 239),
            Color::Rgb(30, 102, 245),
            Color::Rgb(210, 15, 57),
            Color::Rgb(23, 146, 153),
            Color::Rgb(254, 100, 11),
            Color::Rgb(234, 118, 203),
        ],
    }
}

/// 8. `tokyo-night` — Tokyo Night (dark).
pub fn tokyo_night() -> ThemeTokens {
    let bg_selected = Color::Rgb(41, 46, 66);
    let fg_primary = Color::Rgb(192, 202, 245);
    let fg_muted = Color::Rgb(115, 122, 162);
    let fg_subtle = Color::Rgb(65, 72, 104);
    let accent = Color::Rgb(122, 162, 247);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(26, 27, 38),
        bg_sidebar: Color::Rgb(22, 22, 30),
        bg_header: Color::Rgb(31, 35, 53),
        bg_composer: Color::Rgb(36, 40, 59),
        bg_elevated: Color::Rgb(36, 40, 59),
        bg_selected,
        bg_code: Color::Rgb(22, 22, 30),
        bg_card: Color::Rgb(31, 35, 53),
        fg_primary,
        fg_secondary: Color::Rgb(169, 177, 214),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(187, 154, 247),
        accent_soft: Color::Rgb(125, 207, 255),
        success: Color::Rgb(158, 206, 106),
        warning: Color::Rgb(224, 175, 104),
        error: Color::Rgb(247, 118, 142),
        info: Color::Rgb(122, 162, 247),
        code_fg: Color::Rgb(255, 158, 100),
        tag_fg: Color::Rgb(187, 154, 247),
        tag_bg: Color::Rgb(46, 42, 72),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Rgb(158, 206, 106),
            Color::Rgb(224, 175, 104),
            Color::Rgb(187, 154, 247),
            Color::Rgb(122, 162, 247),
            Color::Rgb(247, 118, 142),
            Color::Rgb(115, 218, 202),
            Color::Rgb(255, 158, 100),
            Color::Rgb(125, 207, 255),
        ],
    }
}

/// 9. `gruvbox-dark` — Retro warm Gruvbox Dark.
pub fn gruvbox_dark() -> ThemeTokens {
    let bg_selected = Color::Rgb(80, 73, 69);
    let fg_primary = Color::Rgb(235, 219, 178);
    let fg_muted = Color::Rgb(168, 153, 132);
    let fg_subtle = Color::Rgb(102, 92, 84);
    let accent = Color::Rgb(254, 128, 25);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(40, 40, 40),
        bg_sidebar: Color::Rgb(29, 32, 33),
        bg_header: Color::Rgb(50, 48, 47),
        bg_composer: Color::Rgb(60, 56, 54),
        bg_elevated: Color::Rgb(60, 56, 54),
        bg_selected,
        bg_code: Color::Rgb(29, 32, 33),
        bg_card: Color::Rgb(50, 48, 47),
        fg_primary,
        fg_secondary: Color::Rgb(213, 196, 161),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(214, 93, 14),
        accent_soft: Color::Rgb(250, 189, 47),
        success: Color::Rgb(184, 187, 38),
        warning: Color::Rgb(250, 189, 47),
        error: Color::Rgb(251, 73, 52),
        info: Color::Rgb(131, 165, 152),
        code_fg: Color::Rgb(142, 192, 124),
        tag_fg: Color::Rgb(211, 134, 155),
        tag_bg: Color::Rgb(60, 56, 54),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Rgb(184, 187, 38),
            Color::Rgb(250, 189, 47),
            Color::Rgb(211, 134, 155),
            Color::Rgb(131, 165, 152),
            Color::Rgb(251, 73, 52),
            Color::Rgb(142, 192, 124),
            Color::Rgb(254, 128, 25),
            Color::Rgb(213, 196, 161),
        ],
    }
}

/// 10. `gruvbox-light` — Warm parchment Gruvbox Light.
pub fn gruvbox_light() -> ThemeTokens {
    let bg_selected = Color::Rgb(213, 196, 161);
    let fg_primary = Color::Rgb(60, 56, 54);
    let fg_muted = Color::Rgb(124, 111, 100);
    let fg_subtle = Color::Rgb(189, 174, 147);
    let accent = Color::Rgb(175, 58, 3);
    ThemeTokens {
        is_light: true,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(251, 241, 199),
        bg_sidebar: Color::Rgb(242, 229, 188),
        bg_header: Color::Rgb(235, 219, 178),
        bg_composer: Color::Rgb(249, 245, 215),
        bg_elevated: Color::Rgb(235, 219, 178),
        bg_selected,
        bg_code: Color::Rgb(242, 229, 188),
        bg_card: Color::Rgb(242, 229, 188),
        fg_primary,
        fg_secondary: Color::Rgb(80, 73, 69),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(157, 0, 6),
        accent_soft: Color::Rgb(181, 118, 20),
        success: Color::Rgb(121, 116, 14),
        warning: Color::Rgb(181, 118, 20),
        error: Color::Rgb(157, 0, 6),
        info: Color::Rgb(7, 102, 120),
        code_fg: Color::Rgb(66, 123, 88),
        tag_fg: Color::Rgb(143, 63, 113),
        tag_bg: Color::Rgb(235, 219, 178),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Rgb(121, 116, 14),
            Color::Rgb(181, 118, 20),
            Color::Rgb(143, 63, 113),
            Color::Rgb(7, 102, 120),
            Color::Rgb(157, 0, 6),
            Color::Rgb(66, 123, 88),
            Color::Rgb(175, 58, 3),
            Color::Rgb(80, 73, 69),
        ],
    }
}

/// 11. `nord` — Arctic blue-gray Nord palette.
pub fn nord() -> ThemeTokens {
    let bg_selected = Color::Rgb(67, 76, 94);
    let fg_primary = Color::Rgb(236, 239, 244);
    let fg_muted = Color::Rgb(143, 158, 179);
    let fg_subtle = Color::Rgb(76, 86, 106);
    let accent = Color::Rgb(136, 192, 208);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(46, 52, 64),
        bg_sidebar: Color::Rgb(39, 44, 54),
        bg_header: Color::Rgb(59, 66, 82),
        bg_composer: Color::Rgb(59, 66, 82),
        bg_elevated: Color::Rgb(59, 66, 82),
        bg_selected,
        bg_code: Color::Rgb(39, 44, 54),
        bg_card: Color::Rgb(59, 66, 82),
        fg_primary,
        fg_secondary: Color::Rgb(216, 222, 233),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(94, 129, 172),
        accent_soft: Color::Rgb(129, 161, 193),
        success: Color::Rgb(163, 190, 140),
        warning: Color::Rgb(235, 203, 139),
        error: Color::Rgb(191, 97, 106),
        info: Color::Rgb(136, 192, 208),
        code_fg: Color::Rgb(208, 135, 112),
        tag_fg: Color::Rgb(216, 222, 233),
        tag_bg: Color::Rgb(76, 86, 106),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Rgb(163, 190, 140),
            Color::Rgb(235, 203, 139),
            Color::Rgb(180, 142, 173),
            Color::Rgb(136, 192, 208),
            Color::Rgb(191, 97, 106),
            Color::Rgb(143, 188, 187),
            Color::Rgb(208, 135, 112),
            Color::Rgb(129, 161, 193),
        ],
    }
}

/// 12. `dracula` — Classic Dracula dark palette.
pub fn dracula() -> ThemeTokens {
    let bg_selected = Color::Rgb(68, 71, 90);
    let fg_primary = Color::Rgb(248, 248, 242);
    let fg_muted = Color::Rgb(98, 114, 164);
    let fg_subtle = Color::Rgb(68, 71, 90);
    let accent = Color::Rgb(189, 147, 249);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(40, 42, 54),
        bg_sidebar: Color::Rgb(33, 34, 44),
        bg_header: Color::Rgb(52, 55, 70),
        bg_composer: Color::Rgb(52, 55, 70),
        bg_elevated: Color::Rgb(56, 58, 76),
        bg_selected,
        bg_code: Color::Rgb(33, 34, 44),
        bg_card: Color::Rgb(48, 50, 66),
        fg_primary,
        fg_secondary: Color::Rgb(210, 212, 224),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(255, 121, 198),
        accent_soft: Color::Rgb(139, 233, 253),
        success: Color::Rgb(80, 250, 123),
        warning: Color::Rgb(241, 250, 140),
        error: Color::Rgb(255, 85, 85),
        info: Color::Rgb(139, 233, 253),
        code_fg: Color::Rgb(255, 184, 108),
        tag_fg: Color::Rgb(255, 121, 198),
        tag_bg: Color::Rgb(68, 71, 90),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Rgb(80, 250, 123),
            Color::Rgb(241, 250, 140),
            Color::Rgb(189, 147, 249),
            Color::Rgb(139, 233, 253),
            Color::Rgb(255, 85, 85),
            Color::Rgb(255, 121, 198),
            Color::Rgb(255, 184, 108),
            Color::Rgb(248, 248, 242),
        ],
    }
}

/// 13. `everforest-dark` — Soft organic green Everforest Dark Medium.
pub fn everforest_dark() -> ThemeTokens {
    let bg_selected = Color::Rgb(71, 82, 88);
    let fg_primary = Color::Rgb(211, 198, 170);
    let fg_muted = Color::Rgb(133, 146, 137);
    let fg_subtle = Color::Rgb(92, 106, 114);
    let accent = Color::Rgb(167, 192, 128);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(45, 53, 59),
        bg_sidebar: Color::Rgb(35, 42, 46),
        bg_header: Color::Rgb(52, 63, 68),
        bg_composer: Color::Rgb(61, 72, 77),
        bg_elevated: Color::Rgb(61, 72, 77),
        bg_selected,
        bg_code: Color::Rgb(35, 42, 46),
        bg_card: Color::Rgb(52, 63, 68),
        fg_primary,
        fg_secondary: Color::Rgb(185, 176, 152),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(131, 192, 146),
        accent_soft: Color::Rgb(127, 187, 179),
        success: Color::Rgb(167, 192, 128),
        warning: Color::Rgb(219, 188, 127),
        error: Color::Rgb(230, 126, 128),
        info: Color::Rgb(127, 187, 179),
        code_fg: Color::Rgb(230, 152, 117),
        tag_fg: Color::Rgb(214, 153, 182),
        tag_bg: Color::Rgb(61, 72, 77),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Rgb(167, 192, 128),
            Color::Rgb(219, 188, 127),
            Color::Rgb(214, 153, 182),
            Color::Rgb(127, 187, 179),
            Color::Rgb(230, 126, 128),
            Color::Rgb(131, 192, 146),
            Color::Rgb(230, 152, 117),
            Color::Rgb(211, 198, 170),
        ],
    }
}

/// 14. `rose-pine` — Muted Soho vibes Rosé Pine (dark).
pub fn rose_pine() -> ThemeTokens {
    let bg_selected = Color::Rgb(64, 61, 82);
    let fg_primary = Color::Rgb(224, 222, 244);
    let fg_muted = Color::Rgb(144, 140, 170);
    let fg_subtle = Color::Rgb(82, 79, 103);
    let accent = Color::Rgb(196, 167, 231);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Rgb(25, 23, 36),
        bg_sidebar: Color::Rgb(31, 29, 46),
        bg_header: Color::Rgb(38, 35, 58),
        bg_composer: Color::Rgb(38, 35, 58),
        bg_elevated: Color::Rgb(38, 35, 58),
        bg_selected,
        bg_code: Color::Rgb(31, 29, 46),
        bg_card: Color::Rgb(31, 29, 46),
        fg_primary,
        fg_secondary: Color::Rgb(188, 185, 212),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Rgb(49, 116, 143),
        accent_soft: Color::Rgb(156, 207, 216),
        success: Color::Rgb(156, 207, 216),
        warning: Color::Rgb(246, 193, 119),
        error: Color::Rgb(235, 111, 146),
        info: Color::Rgb(49, 116, 143),
        code_fg: Color::Rgb(235, 188, 186),
        tag_fg: Color::Rgb(235, 188, 186),
        tag_bg: Color::Rgb(64, 61, 82),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Rgb(156, 207, 216),
            Color::Rgb(246, 193, 119),
            Color::Rgb(196, 167, 231),
            Color::Rgb(49, 116, 143),
            Color::Rgb(235, 111, 146),
            Color::Rgb(235, 188, 186),
            Color::Rgb(224, 222, 244),
            Color::Rgb(144, 140, 170),
        ],
    }
}

/// 15. `editorial-dark` — Calm RTT-inspired editorial minimal dark palette.
///
/// Uses `Color::Reset` for `bg_canvas` and `bg_sidebar` so the host terminal's
/// native background and translucency shine through, paired with a calibrated
/// 4-step neutral contrast ladder (`#ffffff`, `#c8c8c8`, `#8c8c8c`, `#555555`)
/// without relying on `Modifier::DIM`.
pub fn editorial_dark() -> ThemeTokens {
    let bg_elevated = Color::Rgb(28, 30, 36);
    let bg_selected = Color::Rgb(55, 55, 61);
    let fg_primary = Color::Rgb(255, 255, 255);
    let fg_muted = Color::Rgb(140, 140, 140);
    let border = Color::Rgb(85, 85, 85);
    let accent = Color::Rgb(122, 162, 247);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Reset,
        bg_sidebar: Color::Reset,
        bg_header: Color::Reset,
        bg_composer: bg_elevated,
        bg_elevated,
        bg_selected,
        bg_code: bg_elevated,
        bg_card: bg_elevated,
        fg_primary,
        fg_secondary: Color::Rgb(200, 200, 200),
        fg_muted,
        fg_subtle: border,
        accent,
        accent_deep: Color::Rgb(61, 89, 161),
        accent_soft: Color::Rgb(147, 197, 253),
        success: Color::Rgb(52, 211, 153),
        warning: Color::Rgb(251, 191, 36),
        error: Color::Rgb(241, 76, 76),
        info: Color::Rgb(56, 189, 248),
        code_fg: Color::Rgb(251, 191, 36),
        tag_fg: Color::Rgb(196, 181, 253),
        tag_bg: bg_selected,
        border,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: border,
        author_palette: [
            Color::Rgb(52, 211, 153),
            Color::Rgb(251, 191, 36),
            Color::Rgb(192, 132, 252),
            Color::Rgb(56, 189, 248),
            Color::Rgb(241, 76, 76),
            Color::Rgb(122, 162, 247),
            Color::Rgb(251, 146, 60),
            Color::Rgb(45, 212, 191),
        ],
    }
}

/// 16. `editorial-light` — Calm RTT-inspired editorial minimal light palette.
///
/// Uses `Color::Reset` for `bg_canvas` and `bg_sidebar` so the host terminal's
/// native light background shines through, paired with a calibrated 4-step
/// neutral contrast ladder (`#000000`, `#3c3c3c`, `#707070`, `#c4c4c4`)
/// without relying on `Modifier::DIM`.
pub fn editorial_light() -> ThemeTokens {
    let bg_elevated = Color::Rgb(245, 246, 248);
    let bg_selected = Color::Rgb(228, 228, 228);
    let fg_primary = Color::Rgb(0, 0, 0);
    let fg_muted = Color::Rgb(112, 112, 112);
    let border = Color::Rgb(196, 196, 196);
    let accent = Color::Rgb(37, 99, 235);
    ThemeTokens {
        is_light: true,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Reset,
        bg_sidebar: Color::Reset,
        bg_header: Color::Reset,
        bg_composer: bg_elevated,
        bg_elevated,
        bg_selected,
        bg_code: bg_elevated,
        bg_card: bg_elevated,
        fg_primary,
        fg_secondary: Color::Rgb(60, 60, 60),
        fg_muted,
        fg_subtle: border,
        accent,
        accent_deep: Color::Rgb(29, 78, 216),
        accent_soft: Color::Rgb(3, 105, 161),
        success: Color::Rgb(21, 128, 61),
        warning: Color::Rgb(180, 83, 9),
        error: Color::Rgb(198, 40, 40),
        info: Color::Rgb(3, 105, 161),
        code_fg: Color::Rgb(157, 23, 77),
        tag_fg: accent,
        tag_bg: bg_selected,
        border,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: border,
        author_palette: [
            Color::Rgb(21, 128, 61),
            Color::Rgb(180, 83, 9),
            Color::Rgb(109, 40, 217),
            Color::Rgb(3, 105, 161),
            Color::Rgb(198, 40, 40),
            Color::Rgb(15, 118, 110),
            Color::Rgb(194, 65, 12),
            Color::Rgb(37, 99, 235),
        ],
    }
}

/// Terminal fallback palette for 256-color terminals (`TERM=*256color*`).
pub fn ansi256() -> ThemeTokens {
    let bg_selected = Color::Indexed(237);
    let fg_primary = Color::Indexed(254);
    let fg_muted = Color::Indexed(244);
    let fg_subtle = Color::Indexed(239);
    let accent = Color::Indexed(111);
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: false,
        bg_canvas: Color::Reset,
        bg_sidebar: Color::Indexed(234),
        bg_header: Color::Indexed(235),
        bg_composer: Color::Indexed(234),
        bg_elevated: Color::Indexed(236),
        bg_selected,
        bg_code: Color::Indexed(235),
        bg_card: Color::Indexed(235),
        fg_primary,
        fg_secondary: Color::Indexed(249),
        fg_muted,
        fg_subtle,
        accent,
        accent_deep: Color::Indexed(68),
        accent_soft: Color::Indexed(117),
        success: Color::Indexed(79),
        warning: Color::Indexed(179),
        error: Color::Indexed(204),
        info: Color::Indexed(75),
        code_fg: Color::Indexed(180),
        tag_fg: Color::Indexed(141),
        tag_bg: Color::Indexed(53),
        border: fg_subtle,
        border_focus: accent,
        selection_bg: bg_selected,
        selection_fg: fg_primary,
        divider: fg_subtle,
        author_palette: [
            Color::Indexed(114),
            Color::Indexed(179),
            Color::Indexed(141),
            Color::Indexed(81),
            Color::Indexed(204),
            Color::Indexed(79),
            Color::Indexed(209),
            Color::Indexed(117),
        ],
    }
}

/// Terminal fallback palette for 16-color terminals.
pub fn ansi16() -> ThemeTokens {
    ThemeTokens {
        is_light: false,
        no_color: false,
        ansi16_only: true,
        bg_canvas: Color::Reset,
        bg_sidebar: Color::Reset,
        bg_header: Color::Reset,
        bg_composer: Color::Reset,
        bg_elevated: Color::Reset,
        bg_selected: Color::DarkGray,
        bg_code: Color::Black,
        bg_card: Color::Reset,
        fg_primary: Color::Reset,
        fg_secondary: Color::White,
        fg_muted: Color::DarkGray,
        fg_subtle: Color::DarkGray,
        accent: Color::Cyan,
        accent_deep: Color::Blue,
        accent_soft: Color::LightCyan,
        success: Color::Green,
        warning: Color::Yellow,
        error: Color::Red,
        info: Color::Blue,
        code_fg: Color::Yellow,
        tag_fg: Color::LightMagenta,
        tag_bg: Color::Reset,
        border: Color::DarkGray,
        border_focus: Color::Cyan,
        selection_bg: Color::DarkGray,
        selection_fg: Color::White,
        divider: Color::DarkGray,
        author_palette: [
            Color::Green,
            Color::Yellow,
            Color::Magenta,
            Color::Cyan,
            Color::Red,
            Color::LightGreen,
            Color::LightRed,
            Color::LightBlue,
        ],
    }
}

/// Accessible monochrome `NO_COLOR` palette (all colors set to `Color::Reset`).
pub fn no_color() -> ThemeTokens {
    ThemeTokens {
        is_light: false,
        no_color: true,
        ansi16_only: true,
        bg_canvas: Color::Reset,
        bg_sidebar: Color::Reset,
        bg_header: Color::Reset,
        bg_composer: Color::Reset,
        bg_elevated: Color::Reset,
        bg_selected: Color::Reset,
        bg_code: Color::Reset,
        bg_card: Color::Reset,
        fg_primary: Color::Reset,
        fg_secondary: Color::Reset,
        fg_muted: Color::Reset,
        fg_subtle: Color::Reset,
        accent: Color::Reset,
        accent_deep: Color::Reset,
        accent_soft: Color::Reset,
        success: Color::Reset,
        warning: Color::Reset,
        error: Color::Reset,
        info: Color::Reset,
        code_fg: Color::Reset,
        tag_fg: Color::Reset,
        tag_bg: Color::Reset,
        border: Color::Reset,
        border_focus: Color::Reset,
        selection_bg: Color::Reset,
        selection_fg: Color::Reset,
        divider: Color::Reset,
        author_palette: [Color::Reset; 8],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_all_16_curated_builtin_themes() {
        let entries = builtin_entries();
        assert_eq!(entries.len(), 16);
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "default",
                "midnight-dark",
                "obsidian-dark",
                "daylight-light",
                "warm-paper",
                "catppuccin-mocha",
                "catppuccin-latte",
                "tokyo-night",
                "gruvbox-dark",
                "gruvbox-light",
                "nord",
                "dracula",
                "everforest-dark",
                "rose-pine",
                "editorial-dark",
                "editorial-light",
            ]
        );
    }

    #[test]
    fn default_theme_uses_terminal_inherit_reset_colors() {
        let t = terminal_default();
        assert_eq!(t.bg_canvas, Color::Reset);
        assert_eq!(t.bg_sidebar, Color::Reset);
        assert_eq!(t.bg_header, Color::Reset);
        assert_eq!(t.bg_composer, Color::Reset);
        assert_eq!(t.bg_card, Color::Reset);
        assert_eq!(t.bg_code, Color::Reset);
        assert_eq!(t.fg_primary, Color::Reset);
        assert!(t.is_terminal_inherit());
        assert!(!t.no_color);
    }

    #[test]
    fn light_and_dark_flags_match_palettes() {
        for id in [
            "daylight-light",
            "warm-paper",
            "catppuccin-latte",
            "gruvbox-light",
            "editorial-light",
        ] {
            assert!(
                builtin_theme(id).unwrap().is_light,
                "{id} should have is_light = true"
            );
        }
        for id in [
            "default",
            "midnight-dark",
            "obsidian-dark",
            "catppuccin-mocha",
            "tokyo-night",
            "gruvbox-dark",
            "nord",
            "dracula",
            "everforest-dark",
            "rose-pine",
            "editorial-dark",
        ] {
            assert!(
                !builtin_theme(id).unwrap().is_light,
                "{id} should have is_light = false"
            );
        }
    }

    #[test]
    fn editorial_presets_use_transparent_canvas_and_calibrated_contrast() {
        let dark = editorial_dark();
        assert!(!dark.is_light);
        assert!(!dark.is_terminal_inherit());
        assert_eq!(dark.bg_canvas, Color::Reset);
        assert_eq!(dark.bg_sidebar, Color::Reset);
        assert_eq!(dark.bg_elevated, Color::Rgb(28, 30, 36));
        assert_eq!(dark.bg_selected, Color::Rgb(55, 55, 61));
        assert_ne!(dark.bg_selected, dark.bg_canvas);
        assert_ne!(dark.bg_selected, dark.bg_elevated);
        assert_eq!(dark.fg_primary, Color::Rgb(255, 255, 255));
        assert_eq!(dark.fg_secondary, Color::Rgb(200, 200, 200));
        assert_eq!(dark.fg_muted, Color::Rgb(140, 140, 140));
        assert_eq!(dark.border, Color::Rgb(85, 85, 85));
        assert_eq!(dark.accent, Color::Rgb(122, 162, 247));
        assert_eq!(dark.error, Color::Rgb(241, 76, 76));
        assert_eq!(dark.success, Color::Rgb(52, 211, 153));
        assert_eq!(dark.warning, Color::Rgb(251, 191, 36));
        assert_eq!(dark.info, Color::Rgb(56, 189, 248));

        let light = editorial_light();
        assert!(light.is_light);
        assert!(!light.is_terminal_inherit());
        assert_eq!(light.bg_canvas, Color::Reset);
        assert_eq!(light.bg_sidebar, Color::Reset);
        assert_eq!(light.bg_elevated, Color::Rgb(245, 246, 248));
        assert_eq!(light.bg_selected, Color::Rgb(228, 228, 228));
        assert_ne!(light.bg_selected, light.bg_canvas);
        assert_ne!(light.bg_selected, light.bg_elevated);
        assert_eq!(light.fg_primary, Color::Rgb(0, 0, 0));
        assert_eq!(light.fg_secondary, Color::Rgb(60, 60, 60));
        assert_eq!(light.fg_muted, Color::Rgb(112, 112, 112));
        assert_eq!(light.border, Color::Rgb(196, 196, 196));
        assert_eq!(light.accent, Color::Rgb(37, 99, 235));
        assert_eq!(light.error, Color::Rgb(198, 40, 40));
        assert_eq!(light.success, Color::Rgb(21, 128, 61));
        assert_eq!(light.warning, Color::Rgb(180, 83, 9));
        assert_eq!(light.info, Color::Rgb(3, 105, 161));

        // Direct ID, alias, and editorial-auto resolution
        assert_eq!(builtin_theme("editorial-dark"), Some(dark.clone()));
        assert_eq!(builtin_theme("editorial"), Some(dark.clone()));
        assert_eq!(builtin_theme("editorial_light"), Some(light.clone()));
        let auto_resolved = builtin_theme("editorial-auto").unwrap();
        assert!(auto_resolved == dark || auto_resolved == light);
        if !std::io::IsTerminal::is_terminal(&std::io::stdin())
            || !std::io::IsTerminal::is_terminal(&std::io::stdout())
        {
            assert_eq!(auto_resolved, dark);
        }
    }

    #[test]
    fn normalizes_and_resolves_aliases_case_and_separator_insensitively() {
        assert_eq!(builtin_theme("dark"), Some(midnight_dark()));
        assert_eq!(builtin_theme("clean_dark"), Some(midnight_dark()));
        assert_eq!(builtin_theme("Clean-Dark"), Some(midnight_dark()));
        assert_eq!(builtin_theme("light"), Some(daylight_light()));
        assert_eq!(builtin_theme("catppuccin"), Some(catppuccin_mocha()));
        assert_eq!(builtin_theme("TOKYO_NIGHT"), Some(tokyo_night()));
        assert_eq!(builtin_theme("Rosé Pine"), Some(rose_pine()));
        assert_eq!(builtin_theme("editorial"), Some(editorial_dark()));
        assert_eq!(builtin_theme("Editorial_Light"), Some(editorial_light()));
        assert_eq!(builtin_theme("ansi_256"), Some(ansi256()));
        assert_eq!(builtin_theme("ansi16"), Some(ansi16()));
        assert_eq!(builtin_theme("nocolor"), Some(no_color()));
        assert_eq!(builtin_theme("nonexistent-theme"), None);
    }

    #[test]
    fn detects_terminal_color_tiers_deterministically() {
        assert_eq!(
            detect_terminal_tier_from(true, "truecolor", "xterm-256color", true),
            TerminalColorTier::NoColor
        );
        assert_eq!(
            detect_terminal_tier_from(false, "truecolor", "xterm", false),
            TerminalColorTier::TrueColor
        );
        assert_eq!(
            detect_terminal_tier_from(false, "24bit", "dumb", false),
            TerminalColorTier::TrueColor
        );
        assert_eq!(
            detect_terminal_tier_from(false, "", "dumb", false),
            TerminalColorTier::NoColor
        );
        assert_eq!(
            detect_terminal_tier_from(false, "", "xterm-256color", false),
            TerminalColorTier::Ansi256
        );
        assert_eq!(
            detect_terminal_tier_from(false, "", "xterm", true),
            TerminalColorTier::TrueColor
        );
        if !cfg!(windows) {
            assert_eq!(
                detect_terminal_tier_from(false, "", "", false),
                TerminalColorTier::Ansi256
            );
            assert_eq!(
                detect_terminal_tier_from(false, "", "xterm", false),
                TerminalColorTier::Ansi16
            );
        }
    }

    #[test]
    fn formats_display_labels_for_builtins_fallbacks_and_custom_ids() {
        assert_eq!(display_label_for("default"), "Default (Terminal)");
        assert_eq!(display_label_for("catppuccin"), "Catppuccin Mocha");
        assert_eq!(display_label_for("TOKYO_NIGHT"), "Tokyo Night");
        assert_eq!(display_label_for("auto"), "Auto");
        assert_eq!(display_label_for("editorial-auto"), "Editorial Auto");
        assert_eq!(display_label_for("editorial-dark"), "Editorial Dark");
        assert_eq!(display_label_for("editorial-light"), "Editorial Light");
        assert_eq!(display_label_for("ansi256"), "ANSI 256");
        assert_eq!(display_label_for("ansi16"), "ANSI 16");
        assert_eq!(display_label_for("nocolor"), "No Color");
        assert_eq!(display_label_for("custom-sunset"), "custom-sunset");
    }
}
