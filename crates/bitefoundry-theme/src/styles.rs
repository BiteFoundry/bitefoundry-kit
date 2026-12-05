//! Companion [`SemanticStyles`] style table and [`StatusTone`] enum shared across
//! BiteFoundry TUI applications.
//!
//! Apps can embed [`SemanticStyles`] inside their domain-specific `Theme` struct and
//! implement `Deref<Target = SemanticStyles>` (which itself derefs to [`ThemeTokens`])
//! to inherit every semantic color token and shared style helper (`border_style`, `title`,
//! `selection`, `nav_selection`, `muted_style`, `subtle_style`, `accent_style`,
//! `subject_style`, `code_style`, `quote_style`, `surface_style`, `tag_pill_style`,
//! `prop_pill_style`, `reaction_pill_style`, `heading_style`, `link_style`,
//! `table_header_style`, `diff_added_style`, `status_style`, `author`, and more) while
//! keeping only genuinely app-specific domain styles locally.

use std::ops::{Deref, DerefMut};

use ratatui_core::style::{Color, Modifier, Style};

use crate::builtin::TerminalColorTier;
use crate::color::quantize_color;
pub use crate::tokens::BrandAccent;
use crate::tokens::ThemeTokens;

/// Semantic feedback tone for status labels, badges, callouts, and notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusTone {
    /// Muted / neutral informational state.
    Neutral,
    /// Informational accent tone.
    Info,
    /// Positive / healthy / completed tone.
    Success,
    /// Caution / pending / degraded tone.
    Warning,
    /// Destructive / failed / critical tone.
    Error,
    /// Brand / primary highlight tone.
    Accent,
}

/// Owned semantic style table wrapping [`ThemeTokens`].
///
/// Implements [`Deref`] and [`DerefMut`] to [`ThemeTokens`], exposing both all 29 color
/// tokens and every style helper defined on [`ThemeTokens`] alongside ergonomic short
/// aliases (`title`, `selection`, `nav_selection`, `tag_pill_style`) matching the
/// conventions of BiteFoundry TUI apps.
///
/// # Example
///
/// ```rust
/// use std::ops::Deref;
/// use bitefoundry_theme::{midnight_dark, SemanticStyles, ThemeTokens};
///
/// struct AppTheme {
///     styles: SemanticStyles,
/// }
///
/// impl Deref for AppTheme {
///     type Target = SemanticStyles;
///     fn deref(&self) -> &Self::Target {
///         &self.styles
///     }
/// }
///
/// let theme = AppTheme {
///     styles: SemanticStyles::new(midnight_dark().with_transparent_canvas()),
/// };
/// assert_eq!(theme.bg_canvas, ratatui_core::style::Color::Reset);
/// assert_eq!(theme.title(true), theme.title_style(true));
/// assert_eq!(theme.to_tokens_ref().accent, midnight_dark().accent);
/// # impl AppTheme {
/// #     fn to_tokens_ref(&self) -> &ThemeTokens { self.styles.tokens() }
/// # }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SemanticStyles {
    tokens: ThemeTokens,
    brand: Option<BrandAccent>,
}

impl SemanticStyles {
    /// Creates a new [`SemanticStyles`] from an owned [`ThemeTokens`] palette.
    pub fn new(tokens: ThemeTokens) -> Self {
        Self {
            tokens,
            brand: None,
        }
    }

    /// Creates a new [`SemanticStyles`] with a native application [`BrandAccent`] DNA overlay.
    ///
    /// Automatically overlays neutral transparent-canvas presets (`editorial-light`,
    /// `editorial-dark`, `default`) with the brand primary/selection/border colors while
    /// preserving full colored presets (`tokyo-night`, `catppuccin`, `gruvbox`, etc.),
    /// and retains `brand` for editorial helper styles (`brand_pill_style`,
    /// `sub_accent_style`, `indigo_pill_style`, `brand_rule_style`, etc.).
    pub fn with_brand_accent(tokens: ThemeTokens, brand: BrandAccent) -> Self {
        let tokens = tokens.with_brand_accent(&brand, true);
        Self {
            tokens,
            brand: Some(brand),
        }
    }

    /// Creates a new [`SemanticStyles`] by cloning a borrowed [`ThemeTokens`] palette.
    pub fn from_tokens(tokens: &ThemeTokens) -> Self {
        Self {
            tokens: tokens.clone(),
            brand: None,
        }
    }

    /// Returns a shared reference to the underlying [`ThemeTokens`].
    pub fn tokens(&self) -> &ThemeTokens {
        &self.tokens
    }

    /// Returns a mutable reference to the underlying [`ThemeTokens`].
    pub fn tokens_mut(&mut self) -> &mut ThemeTokens {
        &mut self.tokens
    }

    /// Consumes this wrapper and returns the inner [`ThemeTokens`].
    pub fn into_tokens(self) -> ThemeTokens {
        self.tokens
    }

    /// Returns the attached [`BrandAccent`], if any.
    pub fn brand_accent(&self) -> Option<&BrandAccent> {
        self.brand.as_ref()
    }

    /// Returns `self` with `bg_canvas` set to `Color::Reset` (transparent canvas inheritance).
    pub fn with_transparent_canvas(mut self) -> Self {
        self.tokens = self.tokens.with_transparent_canvas();
        self
    }

    /// Quantizes both the underlying [`ThemeTokens`] (with collision guard) and any
    /// attached [`BrandAccent`] to `tier`.
    pub fn adapt_to_tier(&self, tier: TerminalColorTier) -> Self {
        Self {
            tokens: self.tokens.adapt_to_tier(tier),
            brand: self.brand.map(|b| b.adapt_to_tier(tier)),
        }
    }

    /// Panel title style reflecting focus state (short alias for [`ThemeTokens::title_style`]).
    pub fn title(&self, focused: bool) -> Style {
        self.tokens.title_style(focused)
    }

    /// Non-destructive selection style (short alias for [`ThemeTokens::selection_style`]).
    ///
    /// Uses `REVERSED | BOLD` in `no_color` mode and tints only the background in color modes.
    /// Apps that use `BOLD`-only in `no_color` mode can delegate to [`ThemeTokens::row_selection_style`],
    /// and apps that also reverse in `ansi16_only` mode can delegate to
    /// [`ThemeTokens::accessible_selection_style`].
    pub fn selection(&self) -> Style {
        self.tokens.selection_style()
    }

    /// Single-line list/navigation selection style (short alias for [`ThemeTokens::nav_selection_style`]).
    pub fn nav_selection(&self) -> Style {
        self.tokens.nav_selection_style()
    }

    /// Tag pill style (short alias for [`ThemeTokens::tag_style`]).
    pub fn tag_pill_style(&self) -> Style {
        self.tokens.tag_style()
    }

    // -------------------------------------------------------------------------
    // v0.4 zero-DIM editorial semantic helpers
    // -------------------------------------------------------------------------

    fn effective_tier(&self) -> TerminalColorTier {
        if self.tokens.no_color {
            return TerminalColorTier::NoColor;
        }
        if self.tokens.ansi16_only {
            return TerminalColorTier::Ansi16;
        }
        let samples = [
            self.tokens.fg_primary,
            self.tokens.accent,
            self.tokens.success,
            self.tokens.bg_selected,
        ];
        if samples.iter().any(|c| matches!(c, Color::Rgb(_, _, _))) {
            TerminalColorTier::TrueColor
        } else if samples.iter().any(|c| matches!(c, Color::Indexed(_))) {
            TerminalColorTier::Ansi256
        } else {
            TerminalColorTier::TrueColor
        }
    }

    fn tier_color(&self, color: Color) -> Color {
        quantize_color(color, self.effective_tier())
    }

    /// Secondary brand / editorial sub-accent foreground style (zero-`DIM`).
    ///
    /// Uses [`BrandAccent::secondary`] when a brand overlay is attached, otherwise
    /// falls back to `tokens.accent_soft`.
    pub fn sub_accent_style(&self) -> Style {
        if self.tokens.no_color {
            return Style::default();
        }
        let light = self.tokens.is_light();
        let fg = match self.brand {
            Some(brand) => self.tier_color(brand.secondary(light)),
            None => self.tokens.accent_soft,
        };
        Style::default().fg(fg)
    }

    /// Warm editorial highlight foreground style (zero-`DIM`).
    pub fn warm_accent_style(&self) -> Style {
        if self.tokens.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.tokens.warning)
        }
    }

    /// Brand-tinted editorial hairline rule style (zero-`DIM`).
    pub fn brand_rule_style(&self) -> Style {
        if self.tokens.no_color {
            return Style::default();
        }
        let light = self.tokens.is_light();
        let fg = match self.brand {
            Some(brand) => self.tier_color(brand.primary(light)),
            None => self.tokens.accent,
        };
        Style::default().fg(fg)
    }

    /// Editorial hairline rule / divider style reflecting focus state without `Modifier::DIM`.
    pub fn rule_style(&self, focused: bool) -> Style {
        if self.tokens.no_color {
            if focused {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            }
        } else if focused {
            Style::default().fg(self.tokens.border_focus)
        } else {
            Style::default().fg(self.tokens.divider)
        }
    }

    /// Vertical active indicator bar (`▌` / `┃`) style (zero-`DIM`).
    pub fn active_bar_style(&self) -> Style {
        if self.tokens.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.tokens.accent)
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Compact keyboard shortcut keycap pill style (zero-`DIM`).
    pub fn keycap_style(&self) -> Style {
        if self.tokens.no_color {
            return Style::default().add_modifier(Modifier::BOLD);
        }
        let mut style = Style::default()
            .fg(self.tokens.fg_primary)
            .add_modifier(Modifier::BOLD);
        if !self.tokens.ansi16_only && self.tokens.bg_elevated != Color::Reset {
            style = style.bg(self.tokens.bg_elevated);
        }
        style
    }

    /// Interactive primary brand pill / button style with resting and hovered states (zero-`DIM`).
    pub fn brand_pill_style(&self, hovered: bool) -> Style {
        if self.tokens.no_color {
            return if hovered {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                Style::default().add_modifier(Modifier::BOLD)
            };
        }
        let light = self.tokens.is_light();
        if self.tokens.ansi16_only {
            return if hovered {
                Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
            } else {
                let fg = match self.brand {
                    Some(brand) => self.tier_color(brand.primary(light)),
                    None => self.tokens.accent,
                };
                Style::default().fg(fg).add_modifier(Modifier::BOLD)
            };
        }
        if let Some(brand) = self.brand {
            let (fg, bg) = brand.pill(light, hovered);
            let style = Style::default()
                .fg(self.tier_color(fg))
                .bg(self.tier_color(bg));
            if hovered {
                style.add_modifier(Modifier::BOLD)
            } else {
                style
            }
        } else if hovered {
            let fg = if light {
                self.tier_color(Color::Rgb(255, 255, 255))
            } else {
                self.tier_color(Color::Rgb(16, 18, 24))
            };
            Style::default()
                .fg(fg)
                .bg(self.tokens.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            let bg = if self.tokens.tag_bg != Color::Reset {
                self.tokens.tag_bg
            } else {
                self.tokens.bg_selected
            };
            let mut style = Style::default().fg(self.tokens.accent);
            if bg != Color::Reset {
                style = style.bg(bg);
            }
            style
        }
    }

    /// Calibrated positive / OK tinted status pill style (zero-`DIM`).
    pub fn ok_pill_style(&self) -> Style {
        if self.tokens.no_color {
            return Style::default().add_modifier(Modifier::BOLD);
        }
        if self.tokens.ansi16_only {
            return Style::default()
                .fg(self.tokens.success)
                .add_modifier(Modifier::BOLD);
        }
        let bg = if self.tokens.is_light() {
            self.tier_color(Color::Rgb(230, 244, 234))
        } else {
            self.tier_color(Color::Rgb(22, 48, 36))
        };
        Style::default().fg(self.tokens.success).bg(bg)
    }

    /// Calibrated warning / caution tinted status pill style (zero-`DIM`).
    pub fn warn_pill_style(&self) -> Style {
        if self.tokens.no_color {
            return Style::default().add_modifier(Modifier::BOLD | Modifier::ITALIC);
        }
        if self.tokens.ansi16_only {
            return Style::default()
                .fg(self.tokens.warning)
                .add_modifier(Modifier::BOLD);
        }
        let bg = if self.tokens.is_light() {
            self.tier_color(Color::Rgb(254, 243, 199))
        } else {
            self.tier_color(Color::Rgb(59, 46, 20))
        };
        Style::default().fg(self.tokens.warning).bg(bg)
    }

    /// Tertiary / indigo tinted editorial pill style (zero-`DIM`).
    ///
    /// Uses [`BrandAccent::tertiary`] when a brand overlay is attached, otherwise
    /// defaults to calibrated indigo (`#5E35B1` light / `#B39DDB` dark).
    pub fn indigo_pill_style(&self) -> Style {
        if self.tokens.no_color {
            return Style::default().add_modifier(Modifier::BOLD);
        }
        let light = self.tokens.is_light();
        let raw_fg = match self.brand {
            Some(brand) => brand.tertiary(light),
            None if light => Color::Rgb(94, 53, 177),
            None => Color::Rgb(179, 157, 219),
        };
        let fg = self.tier_color(raw_fg);
        if self.tokens.ansi16_only {
            return Style::default().fg(fg).add_modifier(Modifier::BOLD);
        }
        let bg = if light {
            self.tier_color(Color::Rgb(237, 231, 246))
        } else {
            self.tier_color(Color::Rgb(45, 36, 68))
        };
        Style::default().fg(fg).bg(bg)
    }

    /// Starred / favorite / pinned gold accent style (zero-`DIM`).
    pub fn star_style(&self) -> Style {
        if self.tokens.no_color {
            return Style::default().add_modifier(Modifier::BOLD);
        }
        if self.tokens.ansi16_only {
            return Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD);
        }
        let fg = if self.tokens.is_light() {
            self.tier_color(Color::Rgb(217, 119, 6))
        } else {
            self.tier_color(Color::Rgb(250, 204, 21))
        };
        Style::default().fg(fg)
    }

    /// Calibrated editorial list row selection style (zero-`DIM`).
    ///
    /// Uses `REVERSED | BOLD` in `no_color` and `ansi16_only` modes; in 256/TrueColor
    /// modes applies `selection_fg` (when set) on `bg_selected` with `BOLD`, which
    /// automatically reflects [`BrandAccent::selected`] on neutral editorial presets.
    pub fn editorial_selected_style(&self) -> Style {
        if self.tokens.no_color || self.tokens.ansi16_only {
            return Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
        }
        let mut style = Style::default()
            .bg(self.tokens.bg_selected)
            .add_modifier(Modifier::BOLD);
        if self.tokens.selection_fg != Color::Reset {
            style = style.fg(self.tokens.selection_fg);
        }
        style
    }

    // -------------------------------------------------------------------------
    // v0.7 Modern TUI v2 surface pills & left accent rail helpers (zero-DIM)
    // -------------------------------------------------------------------------

    /// Raised surface pill container style replacing `[key label]` ASCII brackets (zero-`DIM`).
    pub fn surface_pill_style(&self, active_or_hovered: bool) -> Style {
        if self.tokens.no_color {
            return if active_or_hovered {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default().add_modifier(Modifier::UNDERLINED)
            };
        }
        if active_or_hovered {
            self.brand_pill_style(true)
        } else if self.tokens.supports_tonal_surfaces() {
            Style::default()
                .fg(self.tokens.fg_primary)
                .bg(self.tokens.pill_surface_bg())
        } else {
            Style::default().fg(self.tokens.fg_primary)
        }
    }

    /// Accent-bold keycap style painted inside a surface pill (zero-`DIM`).
    pub fn surface_keycap_style(&self, active_or_hovered: bool) -> Style {
        if self.tokens.no_color {
            return Style::default().add_modifier(if active_or_hovered {
                Modifier::REVERSED | Modifier::BOLD
            } else {
                Modifier::BOLD
            });
        }
        if active_or_hovered {
            self.brand_pill_style(true)
        } else if self.tokens.supports_tonal_surfaces() {
            Style::default()
                .fg(self.tokens.accent)
                .bg(self.tokens.pill_surface_bg())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(self.tokens.accent)
                .add_modifier(Modifier::BOLD)
        }
    }

    /// Secondary label foreground style painted inside a surface pill (zero-`DIM`).
    pub fn surface_pill_label_style(&self, active_or_hovered: bool) -> Style {
        if self.tokens.no_color {
            return if active_or_hovered {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
        }
        if active_or_hovered {
            self.brand_pill_style(true)
        } else if self.tokens.supports_tonal_surfaces() {
            Style::default()
                .fg(self.tokens.fg_secondary)
                .bg(self.tokens.pill_surface_bg())
        } else {
            Style::default().fg(self.tokens.fg_secondary)
        }
    }

    /// Continuous left accent rail (`▎`) style painted on selected list rows (zero-`DIM`).
    pub fn accent_rail_style(&self) -> Style {
        if self.tokens.no_color || self.tokens.ansi16_only {
            return Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
        }
        let mut style = Style::default()
            .fg(self.tokens.accent)
            .add_modifier(Modifier::BOLD);
        if self.tokens.bg_selected != Color::Reset {
            style = style.bg(self.tokens.bg_selected);
        }
        style
    }
}

impl Deref for SemanticStyles {
    type Target = ThemeTokens;

    fn deref(&self) -> &Self::Target {
        &self.tokens
    }
}

impl DerefMut for SemanticStyles {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.tokens
    }
}

impl AsRef<ThemeTokens> for SemanticStyles {
    fn as_ref(&self) -> &ThemeTokens {
        &self.tokens
    }
}

impl From<ThemeTokens> for SemanticStyles {
    fn from(tokens: ThemeTokens) -> Self {
        Self::new(tokens)
    }
}

impl From<&ThemeTokens> for SemanticStyles {
    fn from(tokens: &ThemeTokens) -> Self {
        Self::from_tokens(tokens)
    }
}

#[cfg(test)]
mod tests {
    use ratatui_core::style::{Color, Modifier};

    use crate::builtin;

    use super::*;

    fn sample_brand() -> BrandAccent {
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
    fn semantic_styles_derefs_to_tokens_and_aliases_match() {
        let tokens = builtin::midnight_dark();
        let styles = SemanticStyles::from_tokens(&tokens);

        assert_eq!(styles.tokens(), &tokens);
        assert_eq!(styles.as_ref(), &tokens);
        assert_eq!(styles.accent, tokens.accent);
        assert_eq!(styles.bg_sidebar, tokens.bg_sidebar);
        assert_eq!(styles.title(true), tokens.title_style(true));
        assert_eq!(styles.title(false), tokens.title_style(false));
        assert_eq!(styles.selection(), tokens.selection_style());
        assert_eq!(styles.nav_selection(), tokens.nav_selection_style());
        assert_eq!(styles.tag_pill_style(), tokens.tag_style());

        let transparent = styles.clone().with_transparent_canvas();
        assert_eq!(transparent.bg_canvas, Color::Reset);
        assert_eq!(transparent.bg_sidebar, tokens.bg_sidebar);

        let owned = SemanticStyles::from(tokens.clone());
        assert_eq!(owned.into_tokens(), tokens);
    }

    #[test]
    fn deref_mut_allows_app_specific_token_tweaks() {
        let mut styles = SemanticStyles::new(builtin::tokyo_night());
        let custom_accent = Color::Rgb(187, 154, 247);
        styles.accent = custom_accent;
        styles.border_focus = custom_accent;

        assert_eq!(styles.accent, custom_accent);
        assert_eq!(
            styles.border_style(true),
            Style::default().fg(custom_accent)
        );
        assert_eq!(
            styles.title(true),
            Style::default()
                .fg(custom_accent)
                .add_modifier(Modifier::BOLD)
        );
    }

    #[test]
    fn brand_accent_and_all_12_editorial_helpers_are_zero_dim_across_all_modes() {
        let brand = sample_brand();

        let cases = [
            SemanticStyles::with_brand_accent(builtin::editorial_light(), brand),
            SemanticStyles::with_brand_accent(builtin::editorial_dark(), brand),
            SemanticStyles::with_brand_accent(builtin::tokyo_night(), brand),
            SemanticStyles::new(builtin::editorial_light()),
            SemanticStyles::new(builtin::editorial_dark()),
            SemanticStyles::with_brand_accent(builtin::editorial_dark(), brand)
                .adapt_to_tier(TerminalColorTier::Ansi256),
            SemanticStyles::with_brand_accent(builtin::editorial_light(), brand)
                .adapt_to_tier(TerminalColorTier::Ansi16),
            SemanticStyles::with_brand_accent(builtin::no_color(), brand),
        ];

        for styles in &cases {
            let editorial_styles = [
                styles.sub_accent_style(),
                styles.warm_accent_style(),
                styles.brand_rule_style(),
                styles.rule_style(true),
                styles.rule_style(false),
                styles.active_bar_style(),
                styles.keycap_style(),
                styles.brand_pill_style(false),
                styles.brand_pill_style(true),
                styles.ok_pill_style(),
                styles.warn_pill_style(),
                styles.indigo_pill_style(),
                styles.star_style(),
                styles.editorial_selected_style(),
            ];
            for style in editorial_styles {
                assert!(
                    !style.add_modifier.contains(Modifier::DIM),
                    "editorial helper must never emit Modifier::DIM: {style:?}"
                );
            }
        }

        // Verify brand DNA colors on neutral light & dark presets
        let light = SemanticStyles::with_brand_accent(builtin::editorial_light(), brand);
        assert_eq!(light.brand_accent(), Some(&brand));
        assert_eq!(light.accent, brand.primary_light);
        assert_eq!(light.border_focus, brand.primary_light);
        assert_eq!(
            light.sub_accent_style(),
            Style::default().fg(brand.secondary_light)
        );
        assert_eq!(
            light.brand_rule_style(),
            Style::default().fg(brand.primary_light)
        );
        assert_eq!(
            light.brand_pill_style(false),
            Style::default()
                .fg(brand.pill_fg_light)
                .bg(brand.pill_bg_light)
        );
        assert_eq!(
            light.brand_pill_style(true),
            Style::default()
                .fg(brand.pill_hover_fg_light)
                .bg(brand.pill_hover_bg_light)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(
            light.editorial_selected_style(),
            Style::default()
                .fg(brand.selected_fg_light)
                .bg(brand.selected_bg_light)
                .add_modifier(Modifier::BOLD)
        );
        assert_eq!(light.indigo_pill_style().fg, Some(brand.tertiary_light));

        // Colored preset keeps its own accent/selection while retaining brand for brand_* helpers
        let tokyo_raw = builtin::tokyo_night();
        let tokyo = SemanticStyles::with_brand_accent(tokyo_raw.clone(), brand);
        assert_eq!(tokyo.accent, tokyo_raw.accent);
        assert_eq!(tokyo.bg_selected, tokyo_raw.bg_selected);
        assert_eq!(
            tokyo.editorial_selected_style(),
            Style::default()
                .fg(tokyo_raw.selection_fg)
                .bg(tokyo_raw.bg_selected)
                .add_modifier(Modifier::BOLD)
        );

        // Ansi256 adaptation never leaks Color::Rgb from pill helpers
        let a256 = light.adapt_to_tier(TerminalColorTier::Ansi256);
        for style in [
            a256.brand_pill_style(false),
            a256.brand_pill_style(true),
            a256.ok_pill_style(),
            a256.warn_pill_style(),
            a256.indigo_pill_style(),
            a256.star_style(),
            a256.surface_pill_style(false),
            a256.surface_pill_style(true),
            a256.surface_keycap_style(false),
            a256.surface_pill_label_style(false),
            a256.accent_rail_style(),
        ] {
            assert!(!matches!(style.fg, Some(Color::Rgb(_, _, _))));
            assert!(!matches!(style.bg, Some(Color::Rgb(_, _, _))));
        }
        assert!(!matches!(a256.sidebar_surface_bg(), Color::Rgb(_, _, _)));
        assert!(!matches!(a256.bar_surface_bg(), Color::Rgb(_, _, _)));
        assert!(!matches!(a256.elevated_surface_bg(), Color::Rgb(_, _, _)));
        assert!(!matches!(a256.pill_surface_bg(), Color::Rgb(_, _, _)));
        assert!(!matches!(
            a256.app_dot_color("outlook"),
            Color::Rgb(_, _, _)
        ));
    }

    #[test]
    fn hybrid_tonal_surfaces_and_scrim_behave_cleanly_across_presets() {
        // Hybrid editorial presets keep transparent canvas while providing subtle tonal chrome.
        for tokens in [builtin::editorial_dark(), builtin::editorial_light()] {
            assert!(tokens.supports_tonal_surfaces());
            assert_eq!(tokens.bg_canvas, Color::Reset);
            assert_ne!(tokens.sidebar_surface_bg(), Color::Reset);
            assert_ne!(tokens.bar_surface_bg(), Color::Reset);
            assert_ne!(tokens.elevated_surface_bg(), Color::Reset);
            assert_ne!(tokens.pill_surface_bg(), Color::Reset);
            assert_ne!(tokens.pill_surface_bg(), tokens.bar_surface_bg());
            assert!(tokens.scrim_colors().is_some());
            assert_ne!(tokens.app_dot_color("teams"), Color::Reset);
        }

        // Terminal-inherit, ansi16, and no_color disable tonal surfaces and scrim cleanly.
        for tokens in [
            builtin::terminal_default(),
            builtin::ansi16(),
            builtin::no_color(),
        ] {
            assert!(!tokens.supports_tonal_surfaces());
            assert_eq!(tokens.sidebar_surface_bg(), Color::Reset);
            assert_eq!(tokens.bar_surface_bg(), Color::Reset);
            assert_eq!(tokens.elevated_surface_bg(), Color::Reset);
            assert_eq!(tokens.pill_surface_bg(), Color::Reset);
            assert!(tokens.scrim_colors().is_none());
        }
        assert_eq!(builtin::no_color().app_dot_color("linear"), Color::Reset);
    }
}
