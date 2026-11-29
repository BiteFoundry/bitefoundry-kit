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

use ratatui::style::Style;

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
/// assert_eq!(theme.bg_canvas, ratatui::style::Color::Reset);
/// assert_eq!(theme.title(true), theme.title_style(true));
/// assert_eq!(theme.to_tokens_ref().accent, midnight_dark().accent);
/// # impl AppTheme {
/// #     fn to_tokens_ref(&self) -> &ThemeTokens { self.styles.tokens() }
/// # }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SemanticStyles {
    tokens: ThemeTokens,
}

impl SemanticStyles {
    /// Creates a new [`SemanticStyles`] from an owned [`ThemeTokens`] palette.
    pub fn new(tokens: ThemeTokens) -> Self {
        Self { tokens }
    }

    /// Creates a new [`SemanticStyles`] by cloning a borrowed [`ThemeTokens`] palette.
    pub fn from_tokens(tokens: &ThemeTokens) -> Self {
        Self {
            tokens: tokens.clone(),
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

    /// Returns `self` with `bg_canvas` set to `Color::Reset` (transparent canvas inheritance).
    pub fn with_transparent_canvas(mut self) -> Self {
        self.tokens = self.tokens.with_transparent_canvas();
        self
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
    use ratatui::style::{Color, Modifier};

    use crate::builtin;

    use super::*;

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
}
