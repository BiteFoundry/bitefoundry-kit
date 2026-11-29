//! Shared semantic theme tokens, 14 curated built-in palettes, drop-in `.toml` theme loader,
//! and live-preview Ratatui Theme Picker for BiteFoundry TUI applications.
//!
//! # Quick Example
//!
//! ```rust
//! use bitefoundry_theme::{
//!     discover_themes, resolve_from_catalog, ThemePickerState, ThemeTokens,
//! };
//!
//! // Discover the 14 built-in themes (plus any user `.toml` themes in custom dirs).
//! let catalog = discover_themes(&[]);
//! assert_eq!(catalog.len(), 14);
//!
//! // Resolve a theme by canonical name or alias.
//! let tokens: ThemeTokens = resolve_from_catalog(&catalog, "catppuccin").unwrap();
//! assert!(!tokens.is_light);
//!
//! // Open a live-preview Theme Picker pre-selected to the current theme.
//! let mut picker = ThemePickerState::new(catalog, "midnight-dark");
//! let preview = picker.move_down().unwrap();
//! assert_eq!(preview.id, "obsidian-dark");
//! assert_eq!(picker.original_id(), Some("midnight-dark"));
//! ```

pub mod builtin;
pub mod color;
pub mod loader;
pub mod picker;
pub mod tokens;

pub use builtin::{
    ansi16, ansi256, builtin_entries, builtin_theme, catppuccin_latte, catppuccin_mocha,
    daylight_light, detect_terminal_theme, dracula, everforest_dark, gruvbox_dark, gruvbox_light,
    midnight_dark, no_color, nord, normalize_theme_id, obsidian_dark, resolve_builtin_alias,
    rose_pine, terminal_default, tokyo_night, warm_paper, BuiltinThemeSpec, BUILTIN_THEMES,
};
pub use color::{parse_color, ColorParseError};
pub use loader::{
    default_theme_dirs, discover_themes, load_theme_file, parse_theme_toml, resolve_from_catalog,
    resolve_theme_by_name, shared_themes_dir, ThemeCatalog, ThemeEntry, ThemeLoadError,
    ThemeSource,
};
pub use picker::{draw_theme_picker, ThemePickerState};
pub use tokens::ThemeTokens;
