//! Semantic color token palette and native app [`BrandAccent`] DNA overlay shared
//! across all BiteFoundry TUI applications.

use ratatui_core::style::{Color, Modifier, Style};

use crate::builtin::TerminalColorTier;
use crate::color::{color_to_rgb, quantize_color};
use crate::osc11::{classify_luminance, TerminalBrightness};
use crate::styles::{SemanticStyles, StatusTone};

/// First-class native application brand DNA overlay holding paired light and dark
/// surface colors for primary, secondary, and tertiary brand accents, interactive
/// pills (resting + hovered), and editorial row selection.
///
/// Designed to be defined as a `const` per BiteFoundry TUI application (for example
/// Google Docs Blue `#1A73E8` / `#669DF6`, Teal `#007B83` / `#4FD1C5`, Indigo
/// `#5E35B1` / `#B39DDB`) and overlaid onto neutral presets (`editorial-light`,
/// `editorial-dark`, `default`) via [`ThemeTokens::with_brand_accent`] or
/// [`SemanticStyles::with_brand_accent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrandAccent {
    /// Primary brand accent for light surfaces (e.g. `#1A73E8`).
    pub primary_light: Color,
    /// Primary brand accent for dark surfaces (e.g. `#669DF6`).
    pub primary_dark: Color,
    /// Secondary brand accent for light surfaces (e.g. `#007B83`).
    pub secondary_light: Color,
    /// Secondary brand accent for dark surfaces (e.g. `#4FD1C5`).
    pub secondary_dark: Color,
    /// Tertiary brand accent for light surfaces (e.g. `#5E35B1`).
    pub tertiary_light: Color,
    /// Tertiary brand accent for dark surfaces (e.g. `#B39DDB`).
    pub tertiary_dark: Color,
    /// Resting brand pill foreground on light surfaces.
    pub pill_fg_light: Color,
    /// Resting brand pill background on light surfaces.
    pub pill_bg_light: Color,
    /// Resting brand pill foreground on dark surfaces.
    pub pill_fg_dark: Color,
    /// Resting brand pill background on dark surfaces.
    pub pill_bg_dark: Color,
    /// Hovered brand pill foreground on light surfaces.
    pub pill_hover_fg_light: Color,
    /// Hovered brand pill background on light surfaces.
    pub pill_hover_bg_light: Color,
    /// Hovered brand pill foreground on dark surfaces.
    pub pill_hover_fg_dark: Color,
    /// Hovered brand pill background on dark surfaces.
    pub pill_hover_bg_dark: Color,
    /// Brand-tinted selection foreground on light surfaces.
    pub selected_fg_light: Color,
    /// Brand-tinted selection background on light surfaces.
    pub selected_bg_light: Color,
    /// Brand-tinted selection foreground on dark surfaces.
    pub selected_fg_dark: Color,
    /// Brand-tinted selection background on dark surfaces.
    pub selected_bg_dark: Color,
}

impl BrandAccent {
    /// Returns the primary brand accent color for the requested surface polarity.
    pub const fn primary(&self, is_light: bool) -> Color {
        if is_light {
            self.primary_light
        } else {
            self.primary_dark
        }
    }

    /// Returns the secondary brand accent color for the requested surface polarity.
    pub const fn secondary(&self, is_light: bool) -> Color {
        if is_light {
            self.secondary_light
        } else {
            self.secondary_dark
        }
    }

    /// Returns the tertiary brand accent color for the requested surface polarity.
    pub const fn tertiary(&self, is_light: bool) -> Color {
        if is_light {
            self.tertiary_light
        } else {
            self.tertiary_dark
        }
    }

    /// Returns `(fg, bg)` for the brand pill in resting or hovered state.
    pub const fn pill(&self, is_light: bool, hovered: bool) -> (Color, Color) {
        match (is_light, hovered) {
            (true, false) => (self.pill_fg_light, self.pill_bg_light),
            (true, true) => (self.pill_hover_fg_light, self.pill_hover_bg_light),
            (false, false) => (self.pill_fg_dark, self.pill_bg_dark),
            (false, true) => (self.pill_hover_fg_dark, self.pill_hover_bg_dark),
        }
    }

    /// Returns `(fg, bg)` for brand-tinted row selection.
    pub const fn selected(&self, is_light: bool) -> (Color, Color) {
        if is_light {
            (self.selected_fg_light, self.selected_bg_light)
        } else {
            (self.selected_fg_dark, self.selected_bg_dark)
        }
    }

    /// Quantizes every color slot in this [`BrandAccent`] for the given [`TerminalColorTier`].
    pub fn adapt_to_tier(&self, tier: TerminalColorTier) -> Self {
        Self {
            primary_light: quantize_color(self.primary_light, tier),
            primary_dark: quantize_color(self.primary_dark, tier),
            secondary_light: quantize_color(self.secondary_light, tier),
            secondary_dark: quantize_color(self.secondary_dark, tier),
            tertiary_light: quantize_color(self.tertiary_light, tier),
            tertiary_dark: quantize_color(self.tertiary_dark, tier),
            pill_fg_light: quantize_color(self.pill_fg_light, tier),
            pill_bg_light: quantize_color(self.pill_bg_light, tier),
            pill_fg_dark: quantize_color(self.pill_fg_dark, tier),
            pill_bg_dark: quantize_color(self.pill_bg_dark, tier),
            pill_hover_fg_light: quantize_color(self.pill_hover_fg_light, tier),
            pill_hover_bg_light: quantize_color(self.pill_hover_bg_light, tier),
            pill_hover_fg_dark: quantize_color(self.pill_hover_fg_dark, tier),
            pill_hover_bg_dark: quantize_color(self.pill_hover_bg_dark, tier),
            selected_fg_light: quantize_color(self.selected_fg_light, tier),
            selected_bg_light: quantize_color(self.selected_bg_light, tier),
            selected_fg_dark: quantize_color(self.selected_fg_dark, tier),
            selected_bg_dark: quantize_color(self.selected_bg_dark, tier),
        }
    }
}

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

    // -------------------------------------------------------------------------
    // v0.4 light-surface detection, dynamic tier quantization & BrandAccent DNA
    // -------------------------------------------------------------------------

    /// Accurate light-surface detector.
    ///
    /// Inspects the concrete background surface (`bg_canvas`, falling back to
    /// `bg_elevated` then `bg_sidebar`) using CIE `L*` perceptual lightness
    /// (`> 0.5`). When all surfaces inherit the terminal (`Color::Reset`), infers
    /// polarity from `fg_primary` (dark text implies a light surface) and falls
    /// back to the `is_light` flag.
    pub fn is_light(&self) -> bool {
        if self.no_color {
            return self.is_light;
        }
        for surface in [self.bg_canvas, self.bg_elevated, self.bg_sidebar] {
            if let Some((r, g, b)) = color_to_rgb(surface) {
                return matches!(
                    classify_luminance(u16::from(r) * 257, u16::from(g) * 257, u16::from(b) * 257),
                    TerminalBrightness::Light
                );
            }
        }
        if let Some((r, g, b)) = color_to_rgb(self.fg_primary) {
            return matches!(
                classify_luminance(u16::from(r) * 257, u16::from(g) * 257, u16::from(b) * 257),
                TerminalBrightness::Dark
            );
        }
        self.is_light
    }

    /// Returns `true` when this theme is a neutral transparent-surface preset
    /// (`editorial-light`, `editorial-dark`, `default`, or `ansi16`) rather than a
    /// full colored palette (`tokyo-night`, `catppuccin`, `gruvbox`, etc.).
    pub(crate) fn is_neutral_preset(&self) -> bool {
        !self.no_color
            && self.bg_canvas == Color::Reset
            && self.bg_sidebar == Color::Reset
            && self.bg_header == Color::Reset
    }

    /// Quantizes every color field in this palette to the target
    /// [`TerminalColorTier`] and enforces a contrast collision guard so
    /// `fg_primary`, `fg_secondary`, and `accent` never collapse onto the same
    /// quantized slot as `bg_canvas` or any container surface (`bg_sidebar`,
    /// `bg_header`, `bg_composer`, `bg_elevated`, `bg_card`), and `selection_fg`
    /// never collapses onto `bg_selected` / `selection_bg`.
    pub fn adapt_to_tier(&self, tier: TerminalColorTier) -> ThemeTokens {
        match tier {
            TerminalColorTier::TrueColor => self.clone(),
            TerminalColorTier::NoColor => ThemeTokens {
                is_light: self.is_light(),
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
            },
            TerminalColorTier::Ansi256 | TerminalColorTier::Ansi16 => {
                if self.no_color {
                    return self.clone();
                }
                let light = self.is_light();
                let focus_matches_accent = self.border_focus == self.accent;
                let mut author_palette = [Color::Reset; 8];
                for (dst, &src) in author_palette.iter_mut().zip(self.author_palette.iter()) {
                    *dst = quantize_color(src, tier);
                }
                let mut out = ThemeTokens {
                    is_light: light,
                    no_color: false,
                    ansi16_only: self.ansi16_only || tier == TerminalColorTier::Ansi16,
                    bg_canvas: quantize_color(self.bg_canvas, tier),
                    bg_sidebar: quantize_color(self.bg_sidebar, tier),
                    bg_header: quantize_color(self.bg_header, tier),
                    bg_composer: quantize_color(self.bg_composer, tier),
                    bg_elevated: quantize_color(self.bg_elevated, tier),
                    bg_selected: quantize_color(self.bg_selected, tier),
                    bg_code: quantize_color(self.bg_code, tier),
                    bg_card: quantize_color(self.bg_card, tier),
                    fg_primary: quantize_color(self.fg_primary, tier),
                    fg_secondary: quantize_color(self.fg_secondary, tier),
                    fg_muted: quantize_color(self.fg_muted, tier),
                    fg_subtle: quantize_color(self.fg_subtle, tier),
                    accent: quantize_color(self.accent, tier),
                    accent_deep: quantize_color(self.accent_deep, tier),
                    accent_soft: quantize_color(self.accent_soft, tier),
                    success: quantize_color(self.success, tier),
                    warning: quantize_color(self.warning, tier),
                    error: quantize_color(self.error, tier),
                    info: quantize_color(self.info, tier),
                    code_fg: quantize_color(self.code_fg, tier),
                    tag_fg: quantize_color(self.tag_fg, tier),
                    tag_bg: quantize_color(self.tag_bg, tier),
                    border: quantize_color(self.border, tier),
                    border_focus: quantize_color(self.border_focus, tier),
                    selection_bg: quantize_color(self.selection_bg, tier),
                    selection_fg: quantize_color(self.selection_fg, tier),
                    divider: quantize_color(self.divider, tier),
                    author_palette,
                };

                let surfaces = [
                    out.bg_canvas,
                    out.bg_sidebar,
                    out.bg_header,
                    out.bg_composer,
                    out.bg_elevated,
                    out.bg_card,
                ];
                let selection_bgs = [out.bg_selected, out.selection_bg];
                let code_bgs = [out.bg_code, out.bg_canvas];
                let tag_bgs = [out.tag_bg];

                let fallbacks = TierFallbacks::for_tier(tier, light);

                out.fg_primary =
                    pick_non_colliding(out.fg_primary, &surfaces, fallbacks.fg_primary);
                out.fg_secondary =
                    pick_non_colliding(out.fg_secondary, &surfaces, fallbacks.fg_secondary);
                out.accent = pick_non_colliding(out.accent, &surfaces, fallbacks.accent);
                if focus_matches_accent {
                    out.border_focus = out.accent;
                } else {
                    out.border_focus =
                        pick_non_colliding(out.border_focus, &surfaces, fallbacks.accent);
                }
                out.selection_fg =
                    pick_non_colliding(out.selection_fg, &selection_bgs, fallbacks.selection_fg);
                out.code_fg = pick_non_colliding(out.code_fg, &code_bgs, fallbacks.code_fg);
                out.tag_fg = pick_non_colliding(out.tag_fg, &tag_bgs, fallbacks.tag_fg);

                out
            }
        }
    }

    /// Overlays a native application [`BrandAccent`] onto these tokens.
    ///
    /// When `apply_to_neutral_only` is `true`, the brand primary accent, focus border,
    /// secondary soft accent, selection pair, and tag pill pair are applied cleanly on
    /// neutral transparent-canvas presets (`editorial-light`, `editorial-dark`, `default`),
    /// while full colored palettes (`tokyo-night`, `catppuccin`, `gruvbox`, etc.) are
    /// preserved verbatim. Always leaves `no_color` themes untouched.
    pub fn with_brand_accent(
        &self,
        brand: &BrandAccent,
        apply_to_neutral_only: bool,
    ) -> ThemeTokens {
        if self.no_color {
            return self.clone();
        }
        if apply_to_neutral_only && !self.is_neutral_preset() {
            return self.clone();
        }
        let light = self.is_light();
        let tier = if self.ansi16_only {
            TerminalColorTier::Ansi16
        } else {
            TerminalColorTier::TrueColor
        };
        let adapted_brand = brand.adapt_to_tier(tier);
        let primary = adapted_brand.primary(light);
        let secondary = adapted_brand.secondary(light);
        let (sel_fg, sel_bg) = adapted_brand.selected(light);
        let (pill_fg, pill_bg) = adapted_brand.pill(light, false);

        let mut out = self.clone();
        out.accent = primary;
        out.border_focus = primary;
        out.accent_soft = secondary;
        out.bg_selected = sel_bg;
        out.selection_bg = sel_bg;
        out.selection_fg = sel_fg;
        out.tag_fg = pill_fg;
        out.tag_bg = pill_bg;
        out
    }

    // -------------------------------------------------------------------------
    // v0.7 Modern TUI v2 hybrid tonal surfaces, pills, backdrop scrim & app dots
    // -------------------------------------------------------------------------

    /// Infers the active [`TerminalColorTier`] carried by these tokens so synthesized
    /// surface/scrim/dot colors never leak `Color::Rgb` into 256- or 16-color palettes.
    pub(crate) fn effective_tier(&self) -> TerminalColorTier {
        if self.no_color {
            return TerminalColorTier::NoColor;
        }
        if self.ansi16_only {
            return TerminalColorTier::Ansi16;
        }
        let samples = [self.fg_primary, self.accent, self.success, self.bg_selected];
        if samples.iter().any(|c| matches!(c, Color::Rgb(_, _, _))) {
            TerminalColorTier::TrueColor
        } else if samples.iter().any(|c| matches!(c, Color::Indexed(_))) {
            TerminalColorTier::Ansi256
        } else {
            TerminalColorTier::TrueColor
        }
    }

    fn quantize_for_self(&self, color: Color) -> Color {
        quantize_color(color, self.effective_tier())
    }

    /// Returns `true` when tonal surface fills can separate panes, bars, pills, and floating
    /// cards without outer box-drawing borders.
    ///
    /// True for all curated opaque themes, `editorial-dark`/`editorial-light` (hybrid Acrylic
    /// mode), and `ansi256`; false for `no_color`, `ansi16`, and `default` (terminal-inherit).
    pub fn supports_tonal_surfaces(&self) -> bool {
        !self.no_color && !self.ansi16_only && !self.is_terminal_inherit()
    }

    /// Calibrated surface fill for side rails and inspector drawers.
    ///
    /// Uses `bg_sidebar` on opaque palettes and a subtle calibrated tint on hybrid transparent
    /// presets (`editorial-dark`/`editorial-light`) while `bg_canvas` stays `Color::Reset` so
    /// terminal translucency shines through the primary content area.
    pub fn sidebar_surface_bg(&self) -> Color {
        if !self.supports_tonal_surfaces() {
            return Color::Reset;
        }
        if self.bg_sidebar != Color::Reset {
            return self.bg_sidebar;
        }
        let raw = if self.is_light() {
            Color::Rgb(243, 244, 247)
        } else {
            Color::Rgb(22, 24, 29)
        };
        self.quantize_for_self(raw)
    }

    /// Calibrated surface fill for flat top header bars and bottom status bars.
    pub fn bar_surface_bg(&self) -> Color {
        if !self.supports_tonal_surfaces() {
            return Color::Reset;
        }
        if self.bg_header != Color::Reset {
            return self.bg_header;
        }
        let raw = if self.is_light() {
            Color::Rgb(236, 238, 243)
        } else {
            Color::Rgb(28, 30, 37)
        };
        self.quantize_for_self(raw)
    }

    /// Calibrated surface fill for floating modals, command palettes, and toast cards.
    pub fn elevated_surface_bg(&self) -> Color {
        if !self.supports_tonal_surfaces() {
            return Color::Reset;
        }
        if self.bg_elevated != Color::Reset && !self.is_neutral_preset() {
            return self.bg_elevated;
        }
        let raw = if self.is_light() {
            Color::Rgb(247, 248, 251)
        } else {
            Color::Rgb(33, 36, 44)
        };
        self.quantize_for_self(raw)
    }

    /// Calibrated resting fill for padded surface action pills (replaces `[key label]` brackets).
    ///
    /// Guarantees visible tonal lift against both `bg_canvas` and `bar_surface_bg()`.
    pub fn pill_surface_bg(&self) -> Color {
        if !self.supports_tonal_surfaces() {
            return Color::Reset;
        }
        if self.is_neutral_preset() {
            let raw = if self.is_light() {
                Color::Rgb(225, 229, 238)
            } else {
                Color::Rgb(40, 44, 54)
            };
            return self.quantize_for_self(raw);
        }
        let bar = self.bar_surface_bg();
        let elev = self.elevated_surface_bg();
        if elev != bar {
            elev
        } else if self.bg_selected != Color::Reset && self.bg_selected != bar {
            self.bg_selected
        } else {
            elev
        }
    }

    /// Sidebar / inspector surface style (`sidebar_surface_bg()` + `fg_primary`).
    pub fn surface_sidebar_style(&self) -> Style {
        self.surface_style(self.sidebar_surface_bg())
    }

    /// Top header / bottom status bar surface style (`bar_surface_bg()` + `fg_primary`).
    pub fn surface_bar_style(&self) -> Style {
        self.surface_style(self.bar_surface_bg())
    }

    /// Floating elevated modal / card surface style (`elevated_surface_bg()` + `fg_primary`).
    pub fn surface_elevated_style(&self) -> Style {
        self.surface_style(self.elevated_surface_bg())
    }

    /// Softened `(fg, bg)` backdrop scrim colors applied behind floating modals.
    ///
    /// Returns `None` when tonal surfaces are unavailable (`no_color`, `ansi16`, `default`).
    pub fn scrim_colors(&self) -> Option<(Color, Color)> {
        if !self.supports_tonal_surfaces() {
            return None;
        }
        let (fg, bg) = if self.is_light() {
            (Color::Rgb(168, 172, 180), Color::Rgb(224, 226, 232))
        } else {
            (Color::Rgb(62, 66, 76), Color::Rgb(13, 14, 18))
        };
        Some((self.quantize_for_self(fg), self.quantize_for_self(bg)))
    }

    /// Curated muted brand dot color for each BiteFoundry app (`outlook`, `teams`, `linear`,
    /// `atlassian`, `obsidian`, `notion`, `gdocs`, `onenote`, `sharepoint`, `workstack`).
    ///
    /// Replaces OS color emojis in chrome/sidebars with crisp monochrome-aligned colored dots.
    pub fn app_dot_color(&self, app_id: &str) -> Color {
        if self.no_color {
            return Color::Reset;
        }
        let light = self.is_light();
        let raw = match app_id {
            "outlook" => {
                if light {
                    Color::Rgb(2, 132, 199)
                } else {
                    Color::Rgb(56, 189, 248)
                }
            }
            "teams" => {
                if light {
                    Color::Rgb(79, 70, 229)
                } else {
                    Color::Rgb(129, 140, 248)
                }
            }
            "linear" => {
                if light {
                    Color::Rgb(124, 58, 237)
                } else {
                    Color::Rgb(167, 139, 250)
                }
            }
            "atlassian" => {
                if light {
                    Color::Rgb(37, 99, 235)
                } else {
                    Color::Rgb(96, 165, 250)
                }
            }
            "obsidian" => {
                if light {
                    Color::Rgb(147, 51, 234)
                } else {
                    Color::Rgb(192, 132, 252)
                }
            }
            "notion" => return self.fg_secondary,
            "gdocs" | "google" => {
                if light {
                    Color::Rgb(29, 78, 216)
                } else {
                    Color::Rgb(96, 165, 250)
                }
            }
            "onenote" => {
                if light {
                    Color::Rgb(126, 34, 206)
                } else {
                    Color::Rgb(216, 180, 254)
                }
            }
            "sharepoint" => {
                if light {
                    Color::Rgb(13, 148, 136)
                } else {
                    Color::Rgb(45, 212, 191)
                }
            }
            "workstack" => {
                if light {
                    Color::Rgb(5, 150, 105)
                } else {
                    Color::Rgb(52, 211, 153)
                }
            }
            _ => return self.accent,
        };
        self.quantize_for_self(raw)
    }
}

struct TierFallbacks {
    fg_primary: &'static [Color],
    fg_secondary: &'static [Color],
    accent: &'static [Color],
    selection_fg: &'static [Color],
    code_fg: &'static [Color],
    tag_fg: &'static [Color],
}

impl TierFallbacks {
    const fn for_tier(tier: TerminalColorTier, light: bool) -> Self {
        match (tier, light) {
            (TerminalColorTier::Ansi16, true) => Self {
                fg_primary: &[Color::Black, Color::DarkGray, Color::Blue, Color::White],
                fg_secondary: &[Color::DarkGray, Color::Black, Color::Blue, Color::White],
                accent: &[
                    Color::Blue,
                    Color::Magenta,
                    Color::Cyan,
                    Color::Red,
                    Color::Black,
                ],
                selection_fg: &[Color::Black, Color::White, Color::Blue, Color::LightYellow],
                code_fg: &[Color::Magenta, Color::Blue, Color::Black, Color::White],
                tag_fg: &[Color::Blue, Color::Magenta, Color::Black, Color::White],
            },
            (TerminalColorTier::Ansi16, false) => Self {
                fg_primary: &[Color::White, Color::Gray, Color::LightCyan, Color::Black],
                fg_secondary: &[Color::Gray, Color::White, Color::Cyan, Color::Black],
                accent: &[
                    Color::LightCyan,
                    Color::LightBlue,
                    Color::Cyan,
                    Color::LightYellow,
                    Color::White,
                ],
                selection_fg: &[
                    Color::White,
                    Color::Black,
                    Color::LightYellow,
                    Color::LightCyan,
                ],
                code_fg: &[Color::Yellow, Color::LightYellow, Color::White, Color::Cyan],
                tag_fg: &[
                    Color::LightMagenta,
                    Color::LightCyan,
                    Color::White,
                    Color::Black,
                ],
            },
            (_, true) => Self {
                fg_primary: &[
                    Color::Indexed(16),
                    Color::Indexed(233),
                    Color::Indexed(235),
                    Color::Indexed(237),
                    Color::Indexed(231),
                ],
                fg_secondary: &[
                    Color::Indexed(238),
                    Color::Indexed(236),
                    Color::Indexed(234),
                    Color::Indexed(16),
                    Color::Indexed(231),
                ],
                accent: &[
                    Color::Indexed(26),
                    Color::Indexed(25),
                    Color::Indexed(31),
                    Color::Indexed(55),
                    Color::Indexed(16),
                ],
                selection_fg: &[
                    Color::Indexed(16),
                    Color::Indexed(232),
                    Color::Indexed(231),
                    Color::Indexed(255),
                ],
                code_fg: &[Color::Indexed(127), Color::Indexed(25), Color::Indexed(16)],
                tag_fg: &[Color::Indexed(26), Color::Indexed(55), Color::Indexed(16)],
            },
            (_, false) => Self {
                fg_primary: &[
                    Color::Indexed(231),
                    Color::Indexed(255),
                    Color::Indexed(253),
                    Color::Indexed(251),
                    Color::Indexed(16),
                ],
                fg_secondary: &[
                    Color::Indexed(250),
                    Color::Indexed(252),
                    Color::Indexed(254),
                    Color::Indexed(231),
                    Color::Indexed(16),
                ],
                accent: &[
                    Color::Indexed(111),
                    Color::Indexed(117),
                    Color::Indexed(81),
                    Color::Indexed(141),
                    Color::Indexed(231),
                ],
                selection_fg: &[
                    Color::Indexed(231),
                    Color::Indexed(255),
                    Color::Indexed(16),
                    Color::Indexed(232),
                ],
                code_fg: &[
                    Color::Indexed(180),
                    Color::Indexed(222),
                    Color::Indexed(231),
                ],
                tag_fg: &[
                    Color::Indexed(141),
                    Color::Indexed(183),
                    Color::Indexed(231),
                ],
            },
        }
    }
}

fn collides_with_any(fg: Color, bgs: &[Color]) -> bool {
    fg != Color::Reset && bgs.iter().any(|&bg| bg != Color::Reset && bg == fg)
}

fn pick_non_colliding(current: Color, bgs: &[Color], candidates: &[Color]) -> Color {
    if !collides_with_any(current, bgs) {
        return current;
    }
    candidates
        .iter()
        .copied()
        .find(|&cand| !collides_with_any(cand, bgs))
        .unwrap_or(current)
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

    fn docs_brand() -> BrandAccent {
        BrandAccent {
            primary_light: Color::Rgb(26, 115, 232),
            primary_dark: Color::Rgb(102, 157, 246),
            secondary_light: Color::Rgb(0, 123, 131),
            secondary_dark: Color::Rgb(79, 209, 197),
            tertiary_light: Color::Rgb(94, 53, 177),
            tertiary_dark: Color::Rgb(179, 157, 219),
            pill_fg_light: Color::Rgb(26, 115, 232),
            pill_bg_light: Color::Rgb(232, 240, 254),
            pill_fg_dark: Color::Rgb(138, 180, 248),
            pill_bg_dark: Color::Rgb(30, 44, 68),
            pill_hover_fg_light: Color::Rgb(255, 255, 255),
            pill_hover_bg_light: Color::Rgb(26, 115, 232),
            pill_hover_fg_dark: Color::Rgb(18, 24, 38),
            pill_hover_bg_dark: Color::Rgb(102, 157, 246),
            selected_fg_light: Color::Rgb(23, 78, 166),
            selected_bg_light: Color::Rgb(232, 240, 254),
            selected_fg_dark: Color::Rgb(232, 240, 254),
            selected_bg_dark: Color::Rgb(34, 51, 82),
        }
    }

    #[test]
    fn adapt_to_tier_quantizes_and_prevents_fg_bg_collisions_across_all_16_builtins() {
        for entry in builtin::builtin_entries() {
            let tokens = &entry.tokens;

            // TrueColor is an exact passthrough.
            assert_eq!(
                tokens.adapt_to_tier(TerminalColorTier::TrueColor),
                *tokens,
                "{}: TrueColor must be passthrough",
                entry.id
            );

            // NoColor resets every color field and sets no_color = true.
            let mono = tokens.adapt_to_tier(TerminalColorTier::NoColor);
            assert!(mono.no_color, "{}: NoColor must set no_color", entry.id);
            assert!(
                mono.ansi16_only,
                "{}: NoColor must set ansi16_only",
                entry.id
            );
            assert_eq!(mono.bg_canvas, Color::Reset);
            assert_eq!(mono.fg_primary, Color::Reset);
            assert_eq!(mono.accent, Color::Reset);
            assert_eq!(mono.author_palette, [Color::Reset; 8]);

            // Ansi256 and Ansi16 must never contain Color::Rgb and must have zero fg==bg collisions.
            for tier in [TerminalColorTier::Ansi256, TerminalColorTier::Ansi16] {
                let adapted = tokens.adapt_to_tier(tier);
                if tier == TerminalColorTier::Ansi16 {
                    assert!(adapted.ansi16_only);
                }

                let all_colors = [
                    adapted.bg_canvas,
                    adapted.bg_sidebar,
                    adapted.bg_header,
                    adapted.bg_composer,
                    adapted.bg_elevated,
                    adapted.bg_selected,
                    adapted.bg_code,
                    adapted.bg_card,
                    adapted.fg_primary,
                    adapted.fg_secondary,
                    adapted.fg_muted,
                    adapted.fg_subtle,
                    adapted.accent,
                    adapted.accent_deep,
                    adapted.accent_soft,
                    adapted.success,
                    adapted.warning,
                    adapted.error,
                    adapted.info,
                    adapted.code_fg,
                    adapted.tag_fg,
                    adapted.tag_bg,
                    adapted.border,
                    adapted.border_focus,
                    adapted.selection_bg,
                    adapted.selection_fg,
                    adapted.divider,
                ];
                for color in all_colors.into_iter().chain(adapted.author_palette) {
                    assert!(
                        !matches!(color, Color::Rgb(_, _, _)),
                        "{} ({tier:?}) leaked Color::Rgb({color:?})",
                        entry.id
                    );
                    if tier == TerminalColorTier::Ansi16 {
                        assert!(
                            !matches!(color, Color::Indexed(_)),
                            "{} (Ansi16) leaked Color::Indexed({color:?})",
                            entry.id
                        );
                    }
                }

                let surfaces = [
                    adapted.bg_canvas,
                    adapted.bg_sidebar,
                    adapted.bg_header,
                    adapted.bg_composer,
                    adapted.bg_elevated,
                    adapted.bg_card,
                ];
                for &surface in &surfaces {
                    if surface == Color::Reset {
                        continue;
                    }
                    if adapted.fg_primary != Color::Reset {
                        assert_ne!(
                            adapted.fg_primary, surface,
                            "{} ({tier:?}): fg_primary collided with surface {surface:?}",
                            entry.id
                        );
                    }
                    if adapted.fg_secondary != Color::Reset {
                        assert_ne!(
                            adapted.fg_secondary, surface,
                            "{} ({tier:?}): fg_secondary collided with surface {surface:?}",
                            entry.id
                        );
                    }
                    if adapted.accent != Color::Reset {
                        assert_ne!(
                            adapted.accent, surface,
                            "{} ({tier:?}): accent collided with surface {surface:?}",
                            entry.id
                        );
                    }
                }
                if adapted.selection_fg != Color::Reset && adapted.bg_selected != Color::Reset {
                    assert_ne!(
                        adapted.selection_fg, adapted.bg_selected,
                        "{} ({tier:?}): selection_fg collided with bg_selected",
                        entry.id
                    );
                }
                if adapted.selection_fg != Color::Reset && adapted.selection_bg != Color::Reset {
                    assert_ne!(
                        adapted.selection_fg, adapted.selection_bg,
                        "{} ({tier:?}): selection_fg collided with selection_bg",
                        entry.id
                    );
                }
            }
        }
    }

    #[test]
    fn adapt_to_tier_collision_guard_rescues_synthetic_colliding_palette() {
        let mut synthetic = builtin::midnight_dark();
        // Force RGBs that all quantize to the same slot in both Ansi256 and Ansi16.
        synthetic.bg_canvas = Color::Rgb(18, 18, 18);
        synthetic.fg_primary = Color::Rgb(19, 19, 19);
        synthetic.fg_secondary = Color::Rgb(17, 17, 17);
        synthetic.accent = Color::Rgb(18, 18, 18);
        synthetic.bg_selected = Color::Rgb(85, 85, 85);
        synthetic.selection_bg = Color::Rgb(85, 85, 85);
        synthetic.selection_fg = Color::Rgb(86, 86, 86);

        for tier in [TerminalColorTier::Ansi256, TerminalColorTier::Ansi16] {
            let adapted = synthetic.adapt_to_tier(tier);
            assert_ne!(adapted.fg_primary, adapted.bg_canvas);
            assert_ne!(adapted.fg_secondary, adapted.bg_canvas);
            assert_ne!(adapted.accent, adapted.bg_canvas);
            assert_ne!(adapted.selection_fg, adapted.bg_selected);
            assert_ne!(adapted.selection_fg, adapted.selection_bg);
        }
    }

    #[test]
    fn is_light_method_accurately_detects_surface_polarity() {
        for entry in builtin::builtin_entries() {
            assert_eq!(
                entry.tokens.is_light(),
                entry.is_light,
                "is_light() mismatch for {}",
                entry.id
            );
            assert_eq!(
                entry.tokens.clone().with_transparent_canvas().is_light(),
                entry.is_light,
                "transparent is_light() mismatch for {}",
                entry.id
            );
        }

        // Custom light bg_canvas overrides even if `is_light` bool field was left false.
        let mut custom = builtin::terminal_default();
        custom.bg_canvas = Color::Rgb(250, 248, 244);
        assert!(!custom.is_light);
        assert!(custom.is_light());

        // Quantized light and dark palettes retain accurate polarity.
        assert!(builtin::daylight_light()
            .adapt_to_tier(TerminalColorTier::Ansi16)
            .is_light());
        assert!(!builtin::midnight_dark()
            .adapt_to_tier(TerminalColorTier::Ansi16)
            .is_light());
    }

    #[test]
    fn with_brand_accent_overlays_neutral_presets_and_preserves_colored_presets() {
        let brand = docs_brand();

        // Neutral presets receive brand primary/selected/border_focus when apply_to_neutral_only == true.
        let ed_light = builtin::editorial_light().with_brand_accent(&brand, true);
        assert_eq!(ed_light.accent, brand.primary_light);
        assert_eq!(ed_light.border_focus, brand.primary_light);
        assert_eq!(ed_light.selection_fg, brand.selected_fg_light);
        assert_eq!(ed_light.bg_selected, brand.selected_bg_light);

        let ed_dark = builtin::editorial_dark().with_brand_accent(&brand, true);
        assert_eq!(ed_dark.accent, brand.primary_dark);
        assert_eq!(ed_dark.border_focus, brand.primary_dark);
        assert_eq!(ed_dark.selection_fg, brand.selected_fg_dark);
        assert_eq!(ed_dark.bg_selected, brand.selected_bg_dark);

        let term = builtin::terminal_default().with_brand_accent(&brand, true);
        assert_eq!(term.accent, brand.primary_dark);
        assert_eq!(term.border_focus, brand.primary_dark);
        assert_eq!(term.bg_selected, brand.selected_bg_dark);

        // Full colored presets are preserved untouched when apply_to_neutral_only == true.
        for colored in [
            builtin::tokyo_night(),
            builtin::catppuccin_mocha(),
            builtin::catppuccin_latte(),
            builtin::gruvbox_dark(),
            builtin::gruvbox_light(),
            builtin::midnight_dark(),
            builtin::dracula(),
        ] {
            assert_eq!(colored.with_brand_accent(&brand, true), colored);
        }

        // Force overlay works when apply_to_neutral_only == false.
        let tokyo_forced = builtin::tokyo_night().with_brand_accent(&brand, false);
        assert_eq!(tokyo_forced.accent, brand.primary_dark);
        assert_eq!(tokyo_forced.border_focus, brand.primary_dark);

        // NO_COLOR always stays untouched.
        let mono = builtin::no_color();
        assert_eq!(mono.with_brand_accent(&brand, false), mono);
    }
}
