//! Semantic color token palette shared across all BiteFoundry TUI applications.

use ratatui::style::{Color, Modifier, Style};

use crate::styles::{SemanticStyles, StatusTone};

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

    // -------------------------------------------------------------------------
    // v0.2 additive semantic style helpers & palette utilities
    // -------------------------------------------------------------------------

    /// Returns a copy of these tokens with `bg_canvas` set to `Color::Reset`
    /// so the main canvas inherits the host terminal background while sidebars,
    /// headers, and cards keep their multi-depth surface fills.
    pub fn with_transparent_canvas(mut self) -> Self {
        self.bg_canvas = Color::Reset;
        self
    }

    /// Wraps a clone of these tokens in a [`SemanticStyles`] helper table.
    pub fn semantic_styles(&self) -> SemanticStyles {
        SemanticStyles::from_tokens(self)
    }

    /// Accent color suited for transient toast notifications on this theme.
    pub fn toast_color(&self) -> Color {
        if self.no_color {
            Color::Reset
        } else if self.is_light {
            self.accent
        } else {
            self.accent_soft
        }
    }

    /// Warm highlight `(fg, bg)` pair for `@mention` / high-attention inline callouts.
    pub fn mention_colors(&self) -> (Color, Color) {
        if self.no_color {
            (Color::Reset, Color::Reset)
        } else if self.ansi16_only {
            (Color::Black, Color::Yellow)
        } else if self.is_terminal_inherit() {
            (self.warning, Color::Reset)
        } else if self.is_light {
            (Color::Rgb(124, 45, 18), Color::Rgb(255, 243, 205))
        } else {
            (Color::Rgb(255, 203, 107), Color::Rgb(59, 46, 30))
        }
    }

    /// Style for a container surface painted with `bg` and `fg_primary` (no-op in `no_color`).
    pub fn surface_style(&self, bg: Color) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default().bg(bg).fg(self.fg_primary)
        }
    }

    /// Main canvas surface style (`bg_canvas` + `fg_primary`).
    pub fn canvas_style(&self) -> Style {
        self.surface_style(self.bg_canvas)
    }

    /// Sidebar surface style (`bg_sidebar` + `fg_primary`).
    pub fn sidebar_style(&self) -> Style {
        self.surface_style(self.bg_sidebar)
    }

    /// Top header bar surface style (`bg_header` + `fg_primary`).
    pub fn header_style(&self) -> Style {
        self.surface_style(self.bg_header)
    }

    /// Input / composer surface style (`bg_composer` + `fg_primary`).
    pub fn composer_style(&self) -> Style {
        self.surface_style(self.bg_composer)
    }

    /// Elevated modal / popover surface style (`bg_elevated` + `fg_primary`).
    pub fn elevated_style(&self) -> Style {
        self.surface_style(self.bg_elevated)
    }

    /// Card surface style (`bg_card` + `fg_primary`).
    pub fn card_style(&self) -> Style {
        self.surface_style(self.bg_card)
    }

    /// Divider / horizontal rule style (`DIM` in `no_color` mode).
    pub fn divider_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.divider)
        }
    }

    /// Primary body text style.
    pub fn primary_style(&self) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default().fg(self.fg_primary)
        }
    }

    /// Secondary body text style.
    pub fn secondary_style(&self) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default().fg(self.fg_secondary)
        }
    }

    /// Bold accent foreground style (always includes `Modifier::BOLD`).
    pub fn accent_bold_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.accent)
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Subject / sub-header line style (`accent_soft` + `BOLD`).
    pub fn subject_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.accent_soft)
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Non-destructive row selection style that uses `BOLD` (without `REVERSED`) in `no_color` mode
    /// and tints only the background in color modes without clobbering child span foregrounds.
    pub fn row_selection_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().bg(self.bg_selected)
        }
    }

    /// Non-destructive selection style that falls back to `REVERSED | BOLD` in both
    /// `no_color` and `ansi16_only` modes, and tints only `bg_selected` otherwise.
    pub fn accessible_selection_style(&self) -> Style {
        if self.no_color || self.ansi16_only {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default().bg(self.bg_selected)
        }
    }

    /// Resolves the semantic color for a [`StatusTone`] (`Color::Reset` in `no_color` mode).
    pub fn status_color(&self, tone: StatusTone) -> Color {
        if self.no_color {
            return Color::Reset;
        }
        match tone {
            StatusTone::Neutral => self.fg_muted,
            StatusTone::Info => self.info,
            StatusTone::Success => self.success,
            StatusTone::Warning => self.warning,
            StatusTone::Error => self.error,
            StatusTone::Accent => self.accent,
        }
    }

    /// Foreground style for a [`StatusTone`] with clean `no_color` modifier degradation.
    pub fn status_style(&self, tone: StatusTone) -> Style {
        if self.no_color {
            return match tone {
                StatusTone::Neutral => Style::default().add_modifier(Modifier::DIM),
                StatusTone::Info | StatusTone::Success | StatusTone::Accent => {
                    Style::default().add_modifier(Modifier::BOLD)
                }
                StatusTone::Warning => {
                    Style::default().add_modifier(Modifier::BOLD | Modifier::ITALIC)
                }
                StatusTone::Error => {
                    Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
                }
            };
        }
        Style::default().fg(self.status_color(tone))
    }

    /// Success semantic foreground style.
    pub fn success_style(&self) -> Style {
        self.status_style(StatusTone::Success)
    }

    /// Warning semantic foreground style.
    pub fn warning_style(&self) -> Style {
        self.status_style(StatusTone::Warning)
    }

    /// Error semantic foreground style.
    pub fn error_style(&self) -> Style {
        self.status_style(StatusTone::Error)
    }

    /// Informational semantic foreground style.
    pub fn info_style(&self) -> Style {
        self.status_style(StatusTone::Info)
    }

    /// Solid high-contrast bold badge / lozenge style (`REVERSED | BOLD` in `no_color` mode).
    pub fn badge_style(&self, fg: Color, bg: Color) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD)
        }
    }

    /// Tinted pill style (`BOLD` in `no_color`, `fg + BOLD` in `ansi16_only`, `fg + bg` otherwise).
    pub fn pill_style(&self, fg: Color, bg: Color) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else if self.ansi16_only {
            Style::default().fg(fg).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(fg).bg(bg)
        }
    }

    /// Neutral metadata / property pill style (`fg_secondary` on `bg_elevated`).
    pub fn prop_pill_style(&self) -> Style {
        if self.no_color {
            Style::default()
        } else {
            Style::default().fg(self.fg_secondary).bg(self.bg_elevated)
        }
    }

    /// Interactive reaction / toggle pill style supporting active (self-reacted) and inactive states.
    pub fn reaction_pill_style(&self, active: bool, active_bg: Color) -> Style {
        if self.no_color {
            if active {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default()
            }
        } else if active {
            Style::default()
                .fg(self.accent)
                .bg(active_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.fg_secondary).bg(self.bg_elevated)
        }
    }

    /// Inline `@mention` highlight pill style.
    pub fn mention_style(&self) -> Style {
        if self.no_color {
            return Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
        }
        let (fg, bg) = self.mention_colors();
        let mut style = Style::default().fg(fg).add_modifier(Modifier::BOLD);
        if bg != Color::Reset {
            style = style.bg(bg);
        }
        style
    }

    /// Markdown heading style for heading levels `1..=6`.
    pub fn heading_style(&self, level: u8) -> Style {
        if self.no_color {
            return match level {
                1 => Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                2 | 3 => Style::default().add_modifier(Modifier::BOLD),
                _ => Style::default().add_modifier(Modifier::BOLD | Modifier::DIM),
            };
        }
        let fg = match level {
            1 => self.accent,
            2 => self.accent_soft,
            3 => self.fg_primary,
            _ => self.fg_secondary,
        };
        Style::default().fg(fg).add_modifier(Modifier::BOLD)
    }

    /// Hyperlink / wikilink style distinguishing resolved vs unresolved targets.
    pub fn link_style(&self, resolved: bool) -> Style {
        if self.no_color {
            return Style::default().add_modifier(Modifier::UNDERLINED);
        }
        let fg = if resolved { self.accent } else { self.fg_muted };
        Style::default().fg(fg).add_modifier(Modifier::UNDERLINED)
    }

    /// Table header row style.
    pub fn table_header_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default()
                .fg(self.accent_soft)
                .bg(self.bg_header)
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Table body row style reflecting selection state.
    pub fn table_row_style(&self, selected: bool) -> Style {
        if selected {
            self.selection_style()
        } else {
            self.primary_style()
        }
    }

    /// Diff added line (`+`) style.
    pub fn diff_added_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.success)
        }
    }

    /// Diff removed line (`-`) style.
    pub fn diff_removed_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::DIM)
        } else {
            Style::default().fg(self.error)
        }
    }

    /// Diff hunk header (`@@ ... @@`) style.
    pub fn diff_hunk_style(&self) -> Style {
        if self.no_color {
            Style::default().add_modifier(Modifier::BOLD | Modifier::ITALIC)
        } else {
            Style::default()
                .fg(self.accent_soft)
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Diff unchanged context line style.
    pub fn diff_context_style(&self) -> Style {
        self.muted_style()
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

    #[test]
    fn transparent_canvas_and_surface_helpers_preserve_colors_and_degrade() {
        let dark = builtin::midnight_dark();
        let transparent = dark.clone().with_transparent_canvas();
        assert_eq!(transparent.bg_canvas, Color::Reset);
        assert_eq!(transparent.bg_sidebar, dark.bg_sidebar);
        assert_eq!(
            dark.canvas_style(),
            Style::default().bg(dark.bg_canvas).fg(dark.fg_primary)
        );
        assert_eq!(
            dark.sidebar_style(),
            Style::default().bg(dark.bg_sidebar).fg(dark.fg_primary)
        );
        assert_eq!(
            dark.header_style(),
            Style::default().bg(dark.bg_header).fg(dark.fg_primary)
        );
        assert_eq!(
            dark.composer_style(),
            Style::default().bg(dark.bg_composer).fg(dark.fg_primary)
        );
        assert_eq!(
            dark.elevated_style(),
            Style::default().bg(dark.bg_elevated).fg(dark.fg_primary)
        );
        assert_eq!(
            dark.card_style(),
            Style::default().bg(dark.bg_card).fg(dark.fg_primary)
        );
        assert_eq!(dark.divider_style(), Style::default().fg(dark.divider));

        let mono = builtin::no_color();
        assert_eq!(mono.surface_style(Color::Red), Style::default());
        assert_eq!(mono.canvas_style(), Style::default());
        assert!(mono.divider_style().add_modifier.contains(Modifier::DIM));
    }

    #[test]
    fn text_selection_and_accent_helpers_match_app_parity() {
        let dark = builtin::midnight_dark();
        let light = builtin::daylight_light();
        let a16 = builtin::ansi16();
        let mono = builtin::no_color();

        assert_eq!(dark.primary_style(), Style::default().fg(dark.fg_primary));
        assert_eq!(
            dark.secondary_style(),
            Style::default().fg(dark.fg_secondary)
        );
        assert_eq!(mono.primary_style(), Style::default());
        assert_eq!(mono.secondary_style(), Style::default());

        assert_eq!(
            dark.accent_bold_style(),
            Style::default()
                .fg(dark.accent)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            mono.accent_bold_style(),
            Style::default().add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            dark.subject_style(),
            Style::default()
                .fg(dark.accent_soft)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            mono.subject_style(),
            Style::default().add_modifier(Modifier::BOLD)
        );

        // Selection variants match M365, Notion/Obsidian, and Atlassian parity.
        assert_eq!(
            dark.row_selection_style(),
            Style::default().bg(dark.bg_selected)
        );
        assert_eq!(
            mono.row_selection_style(),
            Style::default().add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            dark.accessible_selection_style(),
            Style::default().bg(dark.bg_selected)
        );
        assert_eq!(
            a16.accessible_selection_style(),
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        );
        assert_eq!(
            mono.accessible_selection_style(),
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        );

        // Toast color adapts to light vs dark vs no_color.
        assert_eq!(dark.toast_color(), dark.accent_soft);
        assert_eq!(light.toast_color(), light.accent);
        assert_eq!(mono.toast_color(), Color::Reset);
    }

    #[test]
    fn status_badge_pill_reaction_and_mention_helpers_cover_all_modes() {
        let dark = builtin::midnight_dark();
        let light = builtin::daylight_light();
        let term = builtin::terminal_default();
        let a16 = builtin::ansi16();
        let mono = builtin::no_color();

        assert_eq!(dark.status_color(StatusTone::Neutral), dark.fg_muted);
        assert_eq!(dark.status_color(StatusTone::Info), dark.info);
        assert_eq!(dark.status_color(StatusTone::Success), dark.success);
        assert_eq!(dark.status_color(StatusTone::Warning), dark.warning);
        assert_eq!(dark.status_color(StatusTone::Error), dark.error);
        assert_eq!(dark.status_color(StatusTone::Accent), dark.accent);
        assert_eq!(mono.status_color(StatusTone::Error), Color::Reset);

        assert_eq!(dark.success_style(), Style::default().fg(dark.success));
        assert_eq!(dark.warning_style(), Style::default().fg(dark.warning));
        assert_eq!(dark.error_style(), Style::default().fg(dark.error));
        assert_eq!(dark.info_style(), Style::default().fg(dark.info));
        assert!(mono.error_style().add_modifier.contains(Modifier::REVERSED));
        assert!(mono.warning_style().add_modifier.contains(Modifier::ITALIC));
        assert!(mono
            .status_style(StatusTone::Neutral)
            .add_modifier
            .contains(Modifier::DIM));

        assert_eq!(
            dark.badge_style(Color::White, Color::Blue),
            Style::default()
                .fg(Color::White)
                .bg(Color::Blue)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            mono.badge_style(Color::White, Color::Blue),
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        );

        assert_eq!(
            dark.pill_style(dark.tag_fg, dark.tag_bg),
            Style::default().fg(dark.tag_fg).bg(dark.tag_bg)
        );
        assert_eq!(
            a16.pill_style(Color::Cyan, Color::Blue),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            mono.pill_style(Color::Cyan, Color::Blue),
            Style::default().add_modifier(Modifier::BOLD)
        );

        assert_eq!(
            dark.prop_pill_style(),
            Style::default().fg(dark.fg_secondary).bg(dark.bg_elevated)
        );
        assert_eq!(mono.prop_pill_style(), Style::default());

        let active_bg = Color::Rgb(36, 52, 77);
        assert_eq!(
            dark.reaction_pill_style(true, active_bg),
            Style::default()
                .fg(dark.accent)
                .bg(active_bg)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            dark.reaction_pill_style(false, active_bg),
            Style::default().fg(dark.fg_secondary).bg(dark.bg_elevated)
        );
        assert_eq!(
            mono.reaction_pill_style(true, active_bg),
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        );
        assert_eq!(mono.reaction_pill_style(false, active_bg), Style::default());

        assert_eq!(
            dark.mention_colors(),
            (Color::Rgb(255, 203, 107), Color::Rgb(59, 46, 30))
        );
        assert_eq!(
            light.mention_colors(),
            (Color::Rgb(124, 45, 18), Color::Rgb(255, 243, 205))
        );
        assert_eq!(term.mention_colors(), (term.warning, Color::Reset));
        assert_eq!(a16.mention_colors(), (Color::Black, Color::Yellow));
        assert_eq!(mono.mention_colors(), (Color::Reset, Color::Reset));
        assert_eq!(
            term.mention_style(),
            Style::default()
                .fg(term.warning)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            mono.mention_style(),
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        );
    }

    #[test]
    fn markdown_table_and_diff_helpers_cover_color_and_no_color() {
        let dark = builtin::midnight_dark();
        let mono = builtin::no_color();

        assert_eq!(
            dark.heading_style(1),
            Style::default()
                .fg(dark.accent)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            dark.heading_style(2),
            Style::default()
                .fg(dark.accent_soft)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            dark.heading_style(3),
            Style::default()
                .fg(dark.fg_primary)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            dark.heading_style(4),
            Style::default()
                .fg(dark.fg_secondary)
                .add_modifier(Modifier::BOLD)
        );
        assert!(mono
            .heading_style(1)
            .add_modifier
            .contains(Modifier::UNDERLINED));
        assert!(mono.heading_style(4).add_modifier.contains(Modifier::DIM));

        assert_eq!(
            dark.link_style(true),
            Style::default()
                .fg(dark.accent)
                .add_modifier(Modifier::UNDERLINED)
        );
        assert_eq!(
            dark.link_style(false),
            Style::default()
                .fg(dark.fg_muted)
                .add_modifier(Modifier::UNDERLINED)
        );
        assert_eq!(
            mono.link_style(true),
            Style::default().add_modifier(Modifier::UNDERLINED)
        );

        assert_eq!(
            dark.table_header_style(),
            Style::default()
                .fg(dark.accent_soft)
                .bg(dark.bg_header)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            mono.table_header_style(),
            Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        );
        assert_eq!(dark.table_row_style(true), dark.selection_style());
        assert_eq!(dark.table_row_style(false), dark.primary_style());

        assert_eq!(dark.diff_added_style(), Style::default().fg(dark.success));
        assert_eq!(dark.diff_removed_style(), Style::default().fg(dark.error));
        assert_eq!(
            dark.diff_hunk_style(),
            Style::default()
                .fg(dark.accent_soft)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(dark.diff_context_style(), dark.muted_style());
        assert!(mono
            .diff_added_style()
            .add_modifier
            .contains(Modifier::BOLD));
        assert!(mono
            .diff_removed_style()
            .add_modifier
            .contains(Modifier::DIM));
        assert!(mono
            .diff_hunk_style()
            .add_modifier
            .contains(Modifier::ITALIC));
    }
}
