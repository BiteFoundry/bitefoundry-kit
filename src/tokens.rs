//! Semantic color token palette shared across all BiteFoundry TUI applications.

use ratatui::style::{Color, Modifier, Style};

/// Semantic multi-surface, foreground, accent, and status color tokens for a TUI theme.
///
/// Every BiteFoundry TUI app maps its domain-specific `Theme` struct from `ThemeTokens`
/// so built-in curated palettes and user `.toml` themes work uniformly across the suite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeTokens {
    /// Whether this theme targets a light surface background.
    pub is_light: bool,
    /// True when `NO_COLOR` mode is active (all colors are `Color::Reset`; rely on modifiers).
    pub no_color: bool,
    /// True when restricted to basic 16 ANSI colors (prefer `REVERSED` selection).
    pub ansi16_only: bool,

    // Surfaces
    pub bg_canvas: Color,
    pub bg_sidebar: Color,
    pub bg_header: Color,
    pub bg_composer: Color,
    pub bg_elevated: Color,
    pub bg_selected: Color,
    pub bg_code: Color,
    pub bg_card: Color,

    // Foregrounds
    pub fg_primary: Color,
    pub fg_secondary: Color,
    pub fg_muted: Color,
    pub fg_subtle: Color,

    // Brand, Accent & Semantic
    pub accent: Color,
    pub accent_deep: Color,
    pub accent_soft: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub info: Color,
    pub code_fg: Color,
    pub tag_fg: Color,
    pub tag_bg: Color,

    // Chrome, Borders & Selection
    pub border: Color,
    pub border_focus: Color,
    pub selection_bg: Color,
    pub selection_fg: Color,
    pub divider: Color,

    // Stable multi-author / entity color ring
    pub author_palette: [Color; 8],
}

impl Default for ThemeTokens {
    fn default() -> Self {
        crate::builtin::terminal_default()
    }
}

impl ThemeTokens {
    /// Returns 5 representative preview swatch colors for the Theme Picker:
    /// `[bg_sidebar_or_canvas, accent, success, warning, fg_primary]`.
    pub fn swatches(&self) -> [Color; 5] {
        let bg = if self.bg_sidebar != Color::Reset {
            self.bg_sidebar
        } else {
            self.bg_canvas
        };
        [bg, self.accent, self.success, self.warning, self.fg_primary]
    }

    /// Returns `true` when this theme inherits the host terminal's background and primary foreground.
    pub fn is_terminal_inherit(&self) -> bool {
        !self.no_color
            && self.bg_canvas == Color::Reset
            && self.bg_sidebar == Color::Reset
            && self.fg_primary == Color::Reset
    }

    /// Returns a deterministic color from `author_palette` for an author ID, email, or name.
    pub fn author(&self, key: &str) -> Color {
        if self.no_color {
            return Color::Reset;
        }
        let mut hash: u64 = 5381;
        for byte in key.bytes() {
            hash = hash.wrapping_mul(33).wrapping_add(byte as u64);
        }
        self.author_palette[(hash as usize) % self.author_palette.len()]
    }

    /// Border style that respects `no_color` and focus state.
    pub fn border_style(&self, focused: bool) -> Style {
        if self.no_color {
            return if focused {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default().add_modifier(Modifier::DIM)
            };
        }
        Style::default().fg(if focused {
            self.border_focus
        } else {
            self.border
        })
    }

    /// Non-destructive selection style that tints the background without clobbering child foregrounds.
    pub fn selection_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default().bg(self.bg_selected)
        }
    }

    /// Single-line list/navigation selection style (uses `REVERSED` in `no_color` / `ansi16_only` modes).
    pub fn nav_selection_style(&self) -> Style {
        if self.no_color || self.ansi16_only {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            let mut style = Style::default()
                .bg(self.selection_bg)
                .add_modifier(Modifier::BOLD);
            if self.selection_fg != Color::Reset {
                style = style.fg(self.selection_fg);
            }
            style
        }
    }

    /// Secondary/muted foreground style (uses `DIM` in `no_color` mode).
    pub fn muted_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.fg_muted)
        }
    }

    /// Subtle foreground style (uses `DIM` in `no_color` mode).
    pub fn subtle_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.fg_subtle)
        }
    }

    /// Panel title style reflecting focus state.
    pub fn title_style(&self, focused: bool) -> Style {
        if focused {
            if self.no_color {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(self.accent)
                    .add_modifier(Modifier::BOLD)
            }
        } else {
            self.muted_style()
        }
    }

    /// Accent foreground style.
    pub fn accent_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.accent)
        }
    }

    /// Inline / block code style.
    pub fn code_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.code_fg).bg(self.bg_code)
        }
    }

    /// Blockquote style.
    pub fn quote_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::ITALIC)
        } else {
            Style::default()
                .fg(self.fg_secondary)
                .add_modifier(Modifier::ITALIC)
        }
    }

    /// Tag pill style.
    pub fn tag_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else if self.ansi16_only {
            Style::default()
                .fg(self.tag_fg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.tag_fg).bg(self.tag_bg)
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::builtin;

    use super::*;

    #[test]
    fn swatches_fall_back_from_sidebar_to_canvas() {
        let midnight = builtin::midnight_dark();
        assert_eq!(
            midnight.swatches(),
            [
                midnight.bg_sidebar,
                midnight.accent,
                midnight.success,
                midnight.warning,
                midnight.fg_primary,
            ]
        );

        let term = builtin::terminal_default();
        assert_eq!(term.swatches()[0], Color::Reset);
        assert!(term.is_terminal_inherit());
        assert!(!midnight.is_terminal_inherit());
    }

    #[test]
    fn author_hash_is_deterministic_and_no_color_safe() {
        let dark = builtin::midnight_dark();
        assert_eq!(
            dark.author("alice@contoso.com"),
            dark.author("alice@contoso.com")
        );
        let _ = dark.author("");

        let mono = builtin::no_color();
        assert_eq!(mono.author("alice@contoso.com"), Color::Reset);
    }

    #[test]
    fn style_helpers_degrade_cleanly_in_no_color() {
        let mono = builtin::no_color();
        assert!(mono
            .border_style(true)
            .add_modifier
            .contains(Modifier::BOLD));
        assert!(mono
            .border_style(false)
            .add_modifier
            .contains(Modifier::DIM));
        assert!(mono
            .nav_selection_style()
            .add_modifier
            .contains(Modifier::REVERSED));
        assert!(mono.muted_style().add_modifier.contains(Modifier::DIM));
        assert!(mono.code_style().add_modifier.contains(Modifier::BOLD));
    }
}
