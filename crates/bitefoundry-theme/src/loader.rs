//! Drop-in `.toml` theme loader, directory discovery, and catalog resolution.
//!
//! Supports Basalt-inspired partial TOML theme overrides with optional `[palette]` tables,
//! top-level or `[roles]` keys, and both `snake_case` and `kebab-case` field names.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use ratatui_core::style::Color;
use serde::{Deserialize, Serialize};

use crate::builtin::{builtin_entries, builtin_theme, normalize_theme_id, resolve_builtin_alias};
use crate::color::{parse_color, ColorParseError};
use crate::tokens::ThemeTokens;

/// Origin of a discovered theme entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeSource {
    /// Built into `bitefoundry-theme`.
    Builtin,
    /// Loaded from a user `.toml` file on disk.
    User(PathBuf),
}

/// A cataloged theme with display metadata and resolved semantic tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeEntry {
    /// Normalized kebab-case identifier (e.g. `"midnight-dark"`, `"solarized-custom"`).
    pub id: String,
    /// Human-readable display label (e.g. `"Midnight Dark"`).
    pub label: String,
    /// Whether the theme targets a light surface background.
    pub is_light: bool,
    /// Built-in or user file origin.
    pub source: ThemeSource,
    /// Fully resolved color tokens.
    pub tokens: ThemeTokens,
}

/// Ordered catalog of built-in and user-discovered themes.
#[derive(Debug, Clone, Default)]
pub struct ThemeCatalog {
    /// Curated built-in themes in display order (with user overrides applied in-place),
    /// followed by custom user themes sorted alphabetically by ID.
    pub entries: Vec<ThemeEntry>,
}

impl ThemeCatalog {
    /// Returns all entries in catalog display order.
    pub fn entries(&self) -> &[ThemeEntry] {
        &self.entries
    }

    /// Number of entries in the catalog.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the catalog has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Finds an entry by exact normalized ID or built-in alias.
    pub fn get(&self, name: &str) -> Option<&ThemeEntry> {
        self.index_of(name).and_then(|idx| self.entries.get(idx))
    }

    /// Returns the index of an entry matching `name` (exact normalized ID first, then alias).
    pub fn index_of(&self, name: &str) -> Option<usize> {
        let norm = normalize_theme_id(name);
        if let Some(idx) = self.entries.iter().position(|e| e.id == norm) {
            return Some(idx);
        }
        let alias = resolve_builtin_alias(name);
        self.entries.iter().position(|e| e.id == alias)
    }
}

/// Error returned when loading or parsing a user `.toml` theme file fails.
#[derive(Debug)]
pub enum ThemeLoadError {
    /// Filesystem read error.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// Invalid TOML syntax or unexpected root structure.
    Toml(toml::de::Error),
    /// Invalid color specification on a specific palette or role key.
    Color { key: String, error: ColorParseError },
    /// Referenced `base` theme does not exist.
    UnknownBase(String),
    /// Invalid field value type (e.g., non-string color value).
    InvalidValue { key: String, reason: String },
}

impl fmt::Display for ThemeLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "failed to read theme file {}: {source}", path.display())
            }
            Self::Toml(err) => write!(f, "invalid theme TOML: {err}"),
            Self::Color { key, error } => write!(f, "invalid color for {key:?}: {error}"),
            Self::UnknownBase(base) => write!(f, "unknown base theme {base:?}"),
            Self::InvalidValue { key, reason } => write!(f, "invalid value for {key:?}: {reason}"),
        }
    }
}

impl std::error::Error for ThemeLoadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Toml(err) => Some(err),
            Self::Color { error, .. } => Some(error),
            Self::UnknownBase(_) | Self::InvalidValue { .. } => None,
        }
    }
}

/// Deserialized metadata header of a drop-in theme `.toml` file.
#[derive(Debug, Default, Deserialize)]
struct ThemeHeader {
    name: Option<String>,
    base: Option<String>,
    #[serde(alias = "is-light")]
    is_light: Option<bool>,
    #[serde(default)]
    palette: HashMap<String, String>,
}

/// Returns the shared BiteFoundry user themes directory (`<config_dir>/bitefoundry/themes`).
pub fn shared_themes_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("bitefoundry").join("themes"))
}

/// Returns the ordered default theme search directories for a BiteFoundry app:
/// `[<shared_config>/bitefoundry/themes, <app_config_dir>/themes]`.
///
/// Later directories take precedence over earlier ones.
pub fn default_theme_dirs(app_config_dir: &Path) -> Vec<PathBuf> {
    let app_dir = app_config_dir.join("themes");
    let mut dirs_out = Vec::with_capacity(2);
    if let Some(shared) = shared_themes_dir() {
        if shared != app_dir {
            dirs_out.push(shared);
        }
    }
    dirs_out.push(app_dir);
    dirs_out
}

/// Parses a drop-in theme `.toml` document into a [`ThemeEntry`].
///
/// Format:
/// - Optional top-level `name`, `is_light` (or `is-light`), and `base` (defaults to `"default"`).
/// - Optional `[palette]` table mapping symbolic color names to `#rrggbb` / ANSI color specs.
/// - Role overrides at top-level or inside `[roles]` (accepting both `snake_case` and `kebab-case`).
pub fn parse_theme_toml(id_fallback: &str, toml_str: &str) -> Result<ThemeEntry, ThemeLoadError> {
    let root: toml::Table = toml::from_str(toml_str).map_err(ThemeLoadError::Toml)?;
    // The header comes out of the already-parsed table rather than a second text parse.
    let header: ThemeHeader = root.clone().try_into().map_err(ThemeLoadError::Toml)?;

    let base_name = header.base.as_deref().unwrap_or("default");
    let mut tokens = builtin_theme(base_name)
        .ok_or_else(|| ThemeLoadError::UnknownBase(base_name.to_string()))?;

    if let Some(is_light) = header.is_light {
        tokens.is_light = is_light;
    }

    // Parse palette entries into resolved Colors (case-insensitive normalized keys).
    let mut palette: HashMap<String, Color> = HashMap::with_capacity(header.palette.len());
    for (key, raw) in &header.palette {
        let color = parse_color(raw).map_err(|error| ThemeLoadError::Color {
            key: format!("palette.{key}"),
            error,
        })?;
        palette.insert(normalize_role_key(key), color);
    }

    let mut explicitly_set: HashSet<String> = HashSet::new();

    // 1. Apply top-level role overrides.
    apply_role_table(&root, &palette, &mut tokens, &mut explicitly_set, true)?;

    // 2. Apply `[roles]` table overrides (takes precedence over top-level if both set).
    if let Some(roles_val) = root.get("roles") {
        let roles_table = roles_val
            .as_table()
            .ok_or_else(|| ThemeLoadError::InvalidValue {
                key: "roles".to_string(),
                reason: "expected a TOML table".to_string(),
            })?;
        apply_role_table(
            roles_table,
            &palette,
            &mut tokens,
            &mut explicitly_set,
            false,
        )?;
    }

    // Keep linked semantic tokens cohesive for partial overrides unless explicitly overridden.
    if explicitly_set.contains("bg_selected") && !explicitly_set.contains("selection_bg") {
        tokens.selection_bg = tokens.bg_selected;
    }
    if explicitly_set.contains("fg_primary")
        && !explicitly_set.contains("selection_fg")
        && !tokens.ansi16_only
    {
        tokens.selection_fg = tokens.fg_primary;
    }
    if explicitly_set.contains("accent") && !explicitly_set.contains("border_focus") {
        tokens.border_focus = tokens.accent;
    }

    let id = normalize_theme_id(id_fallback);
    let label = header
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| title_case_id(&id));

    Ok(ThemeEntry {
        id,
        label,
        is_light: tokens.is_light,
        source: ThemeSource::Builtin,
        tokens,
    })
}

/// Loads and parses a single `.toml` theme file from disk.
pub fn load_theme_file(path: &Path) -> Result<ThemeEntry, ThemeLoadError> {
    let contents = std::fs::read_to_string(path).map_err(|source| ThemeLoadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("custom");
    let mut entry = parse_theme_toml(stem, &contents)?;
    entry.source = ThemeSource::User(path.to_path_buf());
    Ok(entry)
}

/// Discovers built-in and user `.toml` themes from `dirs`.
///
/// - Starts with all 16 curated built-in themes in display order.
/// - Scans each directory in `dirs` in order; later directories override earlier ones.
/// - User themes matching a built-in ID override it in-place with [`ThemeSource::User`].
/// - Additional custom user themes are appended sorted alphabetically by ID.
/// - Missing directories or malformed `.toml` files are skipped gracefully.
pub fn discover_themes(dirs: &[&Path]) -> ThemeCatalog {
    let mut entries = builtin_entries();
    let mut custom_by_id: HashMap<String, ThemeEntry> = HashMap::new();

    for dir in dirs {
        let Ok(read_dir) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = read_dir
            .filter_map(|res| res.ok().map(|e| e.path()))
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
            })
            .collect();
        files.sort();

        for path in files {
            let Ok(entry) = load_theme_file(&path) else {
                continue;
            };
            if let Some(slot) = entries.iter_mut().find(|existing| existing.id == entry.id) {
                *slot = entry;
            } else {
                custom_by_id.insert(entry.id.clone(), entry);
            }
        }
    }

    let mut custom: Vec<ThemeEntry> = custom_by_id.into_values().collect();
    custom.sort_by(|a, b| a.id.cmp(&b.id));
    entries.extend(custom);

    ThemeCatalog { entries }
}

/// Resolves a theme by name from an already-discovered [`ThemeCatalog`].
///
/// Checks exact normalized catalog IDs first, then built-in aliases inside the catalog
/// (so user overrides of built-ins take effect even via aliases like `"dark"` or `"catppuccin"`),
/// and finally falls back to terminal capability palettes (`ansi256`, `ansi16`, `no-color`).
pub fn resolve_from_catalog(catalog: &ThemeCatalog, name: &str) -> Option<ThemeTokens> {
    if let Some(entry) = catalog.get(name) {
        return Some(entry.tokens.clone());
    }
    if resolve_builtin_alias(name) == "editorial-auto" {
        let brightness = crate::osc11::cached_terminal_brightness();
        let target =
            crate::osc11::resolve_auto_theme_id(brightness, "editorial-dark", "editorial-light");
        if let Some(entry) = catalog.get(target) {
            return Some(entry.tokens.clone());
        }
    }
    builtin_theme(name)
}

/// Discovers themes from `dirs` and resolves `name` to [`ThemeTokens`].
pub fn resolve_theme_by_name(name: &str, dirs: &[&Path]) -> Option<ThemeTokens> {
    let catalog = discover_themes(dirs);
    resolve_from_catalog(&catalog, name)
}

/// Discovers built-in and user `.toml` themes from the default search directories for an app
/// (`<shared_config>/bitefoundry/themes` followed by `<app_config_dir>/themes`).
pub fn discover_app_themes(app_config_dir: &Path) -> ThemeCatalog {
    let dirs = default_theme_dirs(app_config_dir);
    let dir_refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
    discover_themes(&dir_refs)
}

/// Outcome of resolving CLI/config theme overrides prior to legacy preset fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamedThemeResolution {
    /// `NO_COLOR` environment variable is active (highest precedence).
    NoColor,
    /// Caller explicitly requested `"auto"` terminal capability detection.
    Auto,
    /// Resolved a built-in or user `.toml` theme into [`ThemeTokens`].
    Resolved(ThemeTokens),
    /// Neither `cli_override` nor `theme_name` resolved to a known theme; fall back to app preset.
    Unresolved,
}

/// Resolves the active named theme with canonical BiteFoundry precedence:
/// 1. `NO_COLOR` environment variable (non-empty) -> [`NamedThemeResolution::NoColor`]
/// 2. `cli_override` (`--theme <name>`)
/// 3. `theme_name` (persisted `config.toml` setting)
/// 4. [`NamedThemeResolution::Unresolved`] (caller falls back to legacy preset)
///
/// Built-in themes, aliases, terminal capability fallbacks (`ansi256`/`ansi16`/`no-color`),
/// `"auto"`, and drop-in `.toml` themes in `<shared>/bitefoundry/themes` and
/// `<app_config_dir>/themes` are all supported without touching disk when neither override
/// nor saved name is specified.
pub fn resolve_named_theme(
    cli_override: Option<&str>,
    theme_name: Option<&str>,
    app_config_dir: &Path,
) -> NamedThemeResolution {
    resolve_named_theme_with_no_color(
        cli_override,
        theme_name,
        app_config_dir,
        crate::builtin::is_no_color_env(),
    )
}

/// Deterministic, environment-free variant of [`resolve_named_theme`] accepting `no_color_env`
/// explicitly for race-free unit testing.
pub fn resolve_named_theme_with_no_color(
    cli_override: Option<&str>,
    theme_name: Option<&str>,
    app_config_dir: &Path,
    no_color_env: bool,
) -> NamedThemeResolution {
    if no_color_env {
        return NamedThemeResolution::NoColor;
    }

    let cli_clean = cli_override.map(str::trim).filter(|s| !s.is_empty());
    let cfg_clean = theme_name.map(str::trim).filter(|s| !s.is_empty());
    if cli_clean.is_none() && cfg_clean.is_none() {
        return NamedThemeResolution::Unresolved;
    }

    let mut catalog: Option<ThemeCatalog> = None;
    for candidate in [cli_clean, cfg_clean].into_iter().flatten() {
        let norm = normalize_theme_id(candidate);
        if norm.is_empty() {
            continue;
        }
        if norm == "auto" {
            return NamedThemeResolution::Auto;
        }
        let cat = catalog.get_or_insert_with(|| discover_app_themes(app_config_dir));
        if let Some(tokens) = resolve_from_catalog(cat, candidate) {
            return NamedThemeResolution::Resolved(tokens);
        }
    }

    NamedThemeResolution::Unresolved
}

fn apply_role_table(
    table: &toml::Table,
    palette: &HashMap<String, Color>,
    tokens: &mut ThemeTokens,
    explicitly_set: &mut HashSet<String>,
    skip_metadata: bool,
) -> Result<(), ThemeLoadError> {
    for (raw_key, value) in table {
        let key = normalize_role_key(raw_key);
        if skip_metadata
            && matches!(
                key.as_str(),
                "name"
                    | "base"
                    | "is_light"
                    | "palette"
                    | "roles"
                    | "author"
                    | "description"
                    | "version"
            )
        {
            continue;
        }

        if key == "author_palette" {
            let arr = value
                .as_array()
                .ok_or_else(|| ThemeLoadError::InvalidValue {
                    key: raw_key.clone(),
                    reason: "expected an array of color strings".to_string(),
                })?;
            if !arr.is_empty() {
                let mut colors = Vec::with_capacity(arr.len());
                for (i, item) in arr.iter().enumerate() {
                    let s = item.as_str().ok_or_else(|| ThemeLoadError::InvalidValue {
                        key: format!("{raw_key}[{i}]"),
                        reason: "expected a color string".to_string(),
                    })?;
                    colors.push(resolve_color_value(raw_key, s, palette)?);
                }
                for (slot, slot_color) in tokens.author_palette.iter_mut().enumerate() {
                    *slot_color = colors[slot % colors.len()];
                }
                explicitly_set.insert("author_palette".to_string());
            }
            continue;
        }

        let Some(canonical_role) = map_role_alias(&key) else {
            // Forgiving parser: ignore unrecognized extra keys.
            continue;
        };

        let raw_str = value.as_str().ok_or_else(|| ThemeLoadError::InvalidValue {
            key: raw_key.clone(),
            reason: "expected a color string".to_string(),
        })?;
        let color = resolve_color_value(raw_key, raw_str, palette)?;
        set_token_role(tokens, canonical_role, color);
        explicitly_set.insert(canonical_role.to_string());
    }
    Ok(())
}

fn resolve_color_value(
    key: &str,
    raw: &str,
    palette: &HashMap<String, Color>,
) -> Result<Color, ThemeLoadError> {
    let trimmed = raw.trim();
    let palette_lookup = trimmed
        .strip_prefix('$')
        .or_else(|| trimmed.strip_prefix("palette."))
        .unwrap_or(trimmed);
    let norm = normalize_role_key(palette_lookup);
    if let Some(&color) = palette.get(&norm) {
        return Ok(color);
    }
    parse_color(trimmed).map_err(|error| ThemeLoadError::Color {
        key: key.to_string(),
        error,
    })
}

fn normalize_role_key(key: &str) -> String {
    key.trim().to_ascii_lowercase().replace('-', "_")
}

fn map_role_alias(key: &str) -> Option<&'static str> {
    match key {
        "bg_canvas" | "bg" | "background" | "canvas" => Some("bg_canvas"),
        "bg_sidebar" | "sidebar_bg" | "sidebar" => Some("bg_sidebar"),
        "bg_header" | "header_bg" | "header" => Some("bg_header"),
        "bg_composer" | "composer_bg" | "input_bg" => Some("bg_composer"),
        "bg_elevated" | "elevated_bg" | "surface" => Some("bg_elevated"),
        "bg_selected" | "selected_bg" | "cursor_bg" => Some("bg_selected"),
        "bg_code" | "code_bg" => Some("bg_code"),
        "bg_card" | "card_bg" => Some("bg_card"),
        "fg_primary" | "fg" | "foreground" | "text" => Some("fg_primary"),
        "fg_secondary" | "text_secondary" => Some("fg_secondary"),
        "fg_muted" | "muted" => Some("fg_muted"),
        "fg_subtle" | "subtle" => Some("fg_subtle"),
        "accent" | "primary" => Some("accent"),
        "accent_deep" => Some("accent_deep"),
        "accent_soft" | "heading" => Some("accent_soft"),
        "success" => Some("success"),
        "warning" => Some("warning"),
        "error" | "danger" => Some("error"),
        "info" => Some("info"),
        "code_fg" | "code" => Some("code_fg"),
        "tag_fg" => Some("tag_fg"),
        "tag_bg" => Some("tag_bg"),
        "border" => Some("border"),
        "border_focus" | "focus_border" => Some("border_focus"),
        "selection_bg" => Some("selection_bg"),
        "selection_fg" => Some("selection_fg"),
        "divider" | "separator" => Some("divider"),
        _ => None,
    }
}

fn set_token_role(tokens: &mut ThemeTokens, role: &str, color: Color) {
    match role {
        "bg_canvas" => tokens.bg_canvas = color,
        "bg_sidebar" => tokens.bg_sidebar = color,
        "bg_header" => tokens.bg_header = color,
        "bg_composer" => tokens.bg_composer = color,
        "bg_elevated" => tokens.bg_elevated = color,
        "bg_selected" => tokens.bg_selected = color,
        "bg_code" => tokens.bg_code = color,
        "bg_card" => tokens.bg_card = color,
        "fg_primary" => tokens.fg_primary = color,
        "fg_secondary" => tokens.fg_secondary = color,
        "fg_muted" => tokens.fg_muted = color,
        "fg_subtle" => tokens.fg_subtle = color,
        "accent" => tokens.accent = color,
        "accent_deep" => tokens.accent_deep = color,
        "accent_soft" => tokens.accent_soft = color,
        "success" => tokens.success = color,
        "warning" => tokens.warning = color,
        "error" => tokens.error = color,
        "info" => tokens.info = color,
        "code_fg" => tokens.code_fg = color,
        "tag_fg" => tokens.tag_fg = color,
        "tag_bg" => tokens.tag_bg = color,
        "border" => tokens.border = color,
        "border_focus" => tokens.border_focus = color,
        "selection_bg" => tokens.selection_bg = color,
        "selection_fg" => tokens.selection_fg = color,
        "divider" => tokens.divider = color,
        _ => {}
    }
}

fn title_case_id(id: &str) -> String {
    id.split('-')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::builtin;

    use super::*;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "bitefoundry-theme-test-{}-{}-{label}",
            std::process::id(),
            id
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_partial_override_defaulting_base_to_terminal_default() {
        let toml = r##"
name = "My Accent"
accent = "#ff00aa"
bg-sidebar = "indexed(234)"
"##;
        let entry = parse_theme_toml("my_accent", toml).unwrap();
        assert_eq!(entry.id, "my-accent");
        assert_eq!(entry.label, "My Accent");
        assert!(!entry.is_light);
        assert_eq!(entry.tokens.accent, Color::Rgb(255, 0, 170));
        assert_eq!(entry.tokens.border_focus, Color::Rgb(255, 0, 170));
        assert_eq!(entry.tokens.bg_sidebar, Color::Indexed(234));
        // Unspecified fields inherit from `default` (terminal inherit).
        assert_eq!(entry.tokens.bg_canvas, Color::Reset);
        assert_eq!(entry.tokens.fg_primary, Color::Reset);
    }

    #[test]
    fn header_fields_keep_their_meaning_and_type_errors() {
        let entry = parse_theme_toml(
            "fallback_id",
            "name = \"  Paper  \"\nbase = \"nord\"\nis_light = true\n\n[palette]\nInk = \"#010203\"\n\n[roles]\naccent = \"ink\"\n",
        )
        .unwrap();
        assert_eq!(entry.id, "fallback-id");
        assert_eq!(entry.label, "Paper");
        assert!(entry.is_light && entry.tokens.is_light);
        assert_eq!(entry.tokens.accent, Color::Rgb(1, 2, 3));
        assert_eq!(entry.tokens.error, builtin::nord().error);

        // No header at all: label derives from the id, base defaults to `default`.
        let bare = parse_theme_toml("bare_theme", "accent = \"#0a0b0c\"\n").unwrap();
        assert_eq!(bare.label, "Bare Theme");
        assert_eq!(bare.tokens.bg_canvas, Color::Reset);

        // Wrongly typed header fields and broken TOML are still `Toml` errors.
        for bad in [
            "name = 5\n",
            "base = true\n",
            "is_light = \"yes\"\n",
            "[palette]\nink = 3\n",
            "name = \n",
        ] {
            assert!(
                matches!(parse_theme_toml("bad", bad), Err(ThemeLoadError::Toml(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn resolves_palette_table_and_roles_with_kebab_and_snake_keys() {
        let toml = r##"
name = "Solar Custom"
base = "nord"
is-light = true

[palette]
cream = "#fdf6e3"
ink = "#073642"
cobalt = "#268bd2"
mint = "bright_green"

[roles]
bg-canvas = "cream"
fg_primary = "$ink"
accent = "palette.cobalt"
heading = "cobalt"
success = "mint"
border-focus = "#cb4b16"
author-palette = ["#268bd2", "#2aa198"]
"##;
        let entry = parse_theme_toml("solar_custom", toml).unwrap();
        assert!(entry.is_light);
        assert!(entry.tokens.is_light);
        assert_eq!(entry.tokens.bg_canvas, Color::Rgb(253, 246, 227));
        assert_eq!(entry.tokens.fg_primary, Color::Rgb(7, 54, 66));
        assert_eq!(entry.tokens.selection_fg, Color::Rgb(7, 54, 66));
        assert_eq!(entry.tokens.accent, Color::Rgb(38, 139, 210));
        assert_eq!(entry.tokens.accent_soft, Color::Rgb(38, 139, 210));
        assert_eq!(entry.tokens.success, Color::LightGreen);
        assert_eq!(entry.tokens.border_focus, Color::Rgb(203, 75, 22));
        assert_eq!(entry.tokens.author_palette[0], Color::Rgb(38, 139, 210));
        assert_eq!(entry.tokens.author_palette[1], Color::Rgb(42, 161, 152));
        assert_eq!(entry.tokens.author_palette[2], Color::Rgb(38, 139, 210));
        // Inherited from nord:
        assert_eq!(entry.tokens.error, builtin::nord().error);
    }

    #[test]
    fn discovers_directory_precedence_and_builtin_overrides() {
        let shared = temp_dir("shared");
        let app = temp_dir("app");

        // Shared defines custom theme + overrides built-in `nord`.
        std::fs::write(
            shared.join("zeta.toml"),
            "name = \"Zeta Shared\"\naccent = \"#112233\"\n",
        )
        .unwrap();
        std::fs::write(
            shared.join("alpha.toml"),
            "name = \"Alpha\"\naccent = \"#445566\"\n",
        )
        .unwrap();
        std::fs::write(
            shared.join("nord.toml"),
            "name = \"Nord Custom\"\nbase = \"nord\"\naccent = \"#ff5500\"\n",
        )
        .unwrap();
        // Invalid file should be skipped without breaking discovery.
        std::fs::write(shared.join("broken.toml"), "this = [not valid toml").unwrap();

        // App dir overrides `zeta` from shared.
        std::fs::write(
            app.join("zeta.toml"),
            "name = \"Zeta App\"\naccent = \"#abcdef\"\n",
        )
        .unwrap();

        let dirs = [shared.as_path(), app.as_path()];
        let catalog = discover_themes(&dirs);

        // 16 built-ins (with `nord` replaced in-place) + 2 custom themes (`alpha`, `zeta`).
        assert_eq!(catalog.len(), 18);

        let nord_idx = catalog.index_of("nord").unwrap();
        assert_eq!(nord_idx, 10);
        let nord_entry = &catalog.entries[nord_idx];
        assert_eq!(nord_entry.label, "Nord Custom");
        assert_eq!(nord_entry.tokens.accent, Color::Rgb(255, 85, 0));
        assert!(matches!(nord_entry.source, ThemeSource::User(_)));

        // Custom themes appear after the 16 built-ins, sorted alphabetically.
        assert_eq!(catalog.entries[16].id, "alpha");
        assert_eq!(catalog.entries[17].id, "zeta");
        assert_eq!(catalog.entries[17].label, "Zeta App");
        assert_eq!(catalog.entries[17].tokens.accent, Color::Rgb(171, 205, 239));

        // Direct name resolution respects overrides and terminal fallbacks.
        let resolved_nord = resolve_theme_by_name("nord", &dirs).unwrap();
        assert_eq!(resolved_nord.accent, Color::Rgb(255, 85, 0));
        assert_eq!(
            resolve_from_catalog(&catalog, "no-color"),
            Some(builtin::no_color())
        );

        let _ = std::fs::remove_dir_all(&shared);
        let _ = std::fs::remove_dir_all(&app);
    }

    #[test]
    fn default_theme_dirs_includes_app_themes_last() {
        let app_cfg = PathBuf::from("/tmp/bitefoundry-example-app");
        let dirs = default_theme_dirs(&app_cfg);
        assert!(!dirs.is_empty());
        assert_eq!(dirs.last().unwrap(), &app_cfg.join("themes"));
    }

    #[test]
    fn resolve_named_theme_honors_precedence_auto_custom_toml_and_no_color() {
        let cfg = temp_dir("resolve-named");
        let themes_dir = cfg.join("themes");
        std::fs::create_dir_all(&themes_dir).unwrap();
        std::fs::write(
            themes_dir.join("solar-flare.toml"),
            "name = \"Solar Flare\"\nbase = \"dracula\"\naccent = \"#ff9900\"\n",
        )
        .unwrap();

        // 1. NO_COLOR wins over everything.
        assert_eq!(
            resolve_named_theme_with_no_color(Some("nord"), Some("dracula"), &cfg, true),
            NamedThemeResolution::NoColor
        );

        // 2. CLI override wins over config theme_name.
        assert_eq!(
            resolve_named_theme_with_no_color(Some("nord"), Some("solar-flare"), &cfg, false),
            NamedThemeResolution::Resolved(builtin::nord())
        );

        // 3. Config theme_name resolves custom drop-in `.toml` theme.
        let custom = resolve_named_theme_with_no_color(None, Some("solar-flare"), &cfg, false);
        match custom {
            NamedThemeResolution::Resolved(tokens) => {
                assert_eq!(tokens.accent, Color::Rgb(255, 153, 0));
                assert_eq!(tokens.error, builtin::dracula().error);
            }
            other => panic!("expected Resolved custom theme, got {other:?}"),
        }

        // 4. Explicit "auto" returns Auto.
        assert_eq!(
            resolve_named_theme_with_no_color(Some("auto"), Some("nord"), &cfg, false),
            NamedThemeResolution::Auto
        );

        // 5. Unknown CLI override falls through to valid config theme_name.
        assert_eq!(
            resolve_named_theme_with_no_color(
                Some("does-not-exist"),
                Some("tokyo_night"),
                &cfg,
                false
            ),
            NamedThemeResolution::Resolved(builtin::tokyo_night())
        );

        // 6. Empty/missing names return Unresolved for legacy preset fallback.
        assert_eq!(
            resolve_named_theme_with_no_color(None, Some("   "), &cfg, false),
            NamedThemeResolution::Unresolved
        );

        let _ = std::fs::remove_dir_all(&cfg);
    }
}
