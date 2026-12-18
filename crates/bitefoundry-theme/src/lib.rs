//! Shared semantic theme tokens, 16 curated built-in palettes, OSC 11 automatic terminal
//! dark/light background detection, drop-in `.toml` theme loader, shared [`SemanticStyles`]
//! style helpers, and live-preview Ratatui Theme Picker for BiteFoundry TUI applications.
//!
//! # Quick Example
//!
//! ```rust
//! use bitefoundry_theme::{
//!     discover_themes, resolve_from_catalog, SemanticStyles, ThemePickerState, ThemeTokens,
//! };
//!
//! // Discover the 16 built-in themes (plus any user `.toml` themes in custom dirs).
//! let catalog = discover_themes(&[]);
//! assert_eq!(catalog.len(), 16);
//!
//! // Resolve a theme by canonical name or alias.
//! let tokens: ThemeTokens = resolve_from_catalog(&catalog, "catppuccin").unwrap();
//! assert!(!tokens.is_light);
//!
//! // Wrap tokens in SemanticStyles for zero-boilerplate Ratatui styling across apps.
//! let styles = SemanticStyles::from_tokens(&tokens);
//! assert_eq!(styles.title(true), tokens.title_style(true));
//!
//! // Open a live-preview Theme Picker pre-selected to the current theme.
//! let mut picker = ThemePickerState::new(catalog, "midnight-dark");
//! let preview = picker.move_down().unwrap();
//! assert_eq!(preview.id, "obsidian-dark");
//! assert_eq!(picker.original_id(), Some("midnight-dark"));
//! assert_eq!(picker.original_theme_id(), "midnight-dark");
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod builtin;
pub mod color;
pub mod loader;
pub mod osc11;
pub mod picker;
pub mod styles;
pub mod tokens;

pub use builtin::{
    ansi16, ansi256, builtin_entries, builtin_theme, catppuccin_latte, catppuccin_mocha,
    daylight_light, detect_terminal_theme, detect_terminal_tier, detect_terminal_tier_from,
    display_label_for, dracula, editorial_dark, editorial_light, everforest_dark, gruvbox_dark,
    gruvbox_light, is_no_color_env, midnight_dark, no_color, nord, normalize_theme_id,
    obsidian_dark, resolve_builtin_alias, rose_pine, terminal_default, tokyo_night, warm_paper,
    BuiltinThemeSpec, TerminalColorTier, BUILTIN_THEMES,
};
pub use color::{parse_color, quantize_color, ColorParseError};
pub use loader::{
    default_theme_dirs, discover_app_themes, discover_themes, load_theme_file, parse_theme_toml,
    resolve_from_catalog, resolve_named_theme, resolve_named_theme_with_no_color,
    resolve_theme_by_name, shared_themes_dir, NamedThemeResolution, ThemeCatalog, ThemeEntry,
    ThemeLoadError, ThemeSource,
};
pub use osc11::{
    classify_luminance, probe_terminal_brightness, resolve_auto_theme, resolve_auto_theme_id,
    TerminalBrightness, DEFAULT_OSC11_TIMEOUT,
};
pub use picker::{
    clear_cjk_safe_area, draw_theme_picker, draw_theme_picker_layout,
    draw_theme_picker_layout_with_confirm_label, ThemePickerLayout, ThemePickerOutcome,
    ThemePickerState,
};
pub use styles::{SemanticStyles, StatusTone};
pub use tokens::{BrandAccent, ThemeTokens};
