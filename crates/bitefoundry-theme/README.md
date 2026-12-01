# bitefoundry-theme

Shared semantic theme tokens, 16 curated built-in palettes, OSC 11 automatic terminal dark/light background detection, drop-in `.toml` theme loader, and live-preview Ratatui Theme Picker for BiteFoundry TUI applications (`teams`, `outlook`, `atlassian`, `obsidian`, `onenote`, `sharepoint`, `notion`).

## Features

- **Semantic [`ThemeTokens`](src/tokens.rs), [`BrandAccent`](src/tokens.rs) & [`SemanticStyles`](src/styles.rs)**: Unified surface, foreground, accent, status, border, selection, badge/pill, markdown, table, diff, and 8-slot author color tokens, native app `BrandAccent` DNA overlays (`with_brand_accent`), 12 zero-`DIM` editorial helpers, `Deref`-friendly `SemanticStyles` composition, and 5-chip preview `swatches()`.
- **Dynamic `TrueColor -> 256 -> 16 -> NoColor` Quantizer** ([`src/color.rs`](src/color.rs), [`src/tokens.rs`](src/tokens.rs)): `quantize_color` and `ThemeTokens::adapt_to_tier` map RGB palettes onto the xterm 6×6×6 cube / 24-step gray ramp or standard ANSI 16 colors with an automatic contrast collision guard so foregrounds and selection never collapse onto surfaces.
- **16 Curated Built-in Themes** ([`src/builtin.rs`](src/builtin.rs)) including RTT-inspired zero-canvas-fill `editorial-dark` and `editorial-light`, plus terminal capability tier detection (`TerminalColorTier`, `detect_terminal_tier`, `display_label_for`), fallbacks (`ansi256`, `ansi16`, `no-color`), and forgiving alias resolution (`dark`, `light`, `editorial`, `editorial-auto`, `catppuccin`, `clean_dark`, underscore/hyphen-insensitive).
- **OSC 11 Automatic Dark/Light Probing** ([`src/osc11.rs`](src/osc11.rs)): Opt-out `osc11` Cargo feature (enabled by default, powered by `terminal-colorsaurus`) that probes the host terminal background brightness (`probe_terminal_brightness`, `resolve_auto_theme`, `classify_luminance`) with instant non-TTY / `NO_COLOR` short-circuiting so pipes and CI never block.
- **Drop-in `.toml` Theme Loader** ([`src/loader.rs`](src/loader.rs)): Basalt-inspired partial overrides with optional `[palette]` tables, top-level or `[roles]` overrides, `snake_case`/`kebab-case` keys, `resolve_named_theme` precedence (`NO_COLOR` > CLI > config > fallback), and layered directory precedence (`shared` -> `app`).
- **CJK-Safe Live-Preview Theme Picker** ([`src/picker.rs`](src/picker.rs)): Centered Ratatui 0.30 (`ratatui-core 0.1` + `ratatui-widgets 0.3`) modal with `clear_cjk_safe_area` wide-glyph edge scrubbing, shared `ThemePickerState::handle_key` -> `ThemePickerOutcome` input controller (arrows/`j`/`k`/Korean 2-beolsik IME/`Ctrl+N`/`Ctrl+P`/`PgUp`/`PgDn`/`Home`/`End`/`/` filter/`Backspace`/`Enter`/`Esc`), instant live preview, 5-chip color swatches, `[Dark]`/`[Light]`/`[Term]`/`[User]` badges, mouse hit-testing (`ThemePickerLayout`), and clean `Esc` revert.

## Built-in Themes

| ID | Label | Mode | Notes |
| --- | --- | --- | --- |
| `default` | Default (Terminal) | Term | Inherits host terminal background & foreground (`Color::Reset`) |
| `midnight-dark` | Midnight Dark | Dark | BiteFoundry classic dark (`teams` / `outlook` / `atlassian`) |
| `obsidian-dark` | Obsidian Dark | Dark | Deep `#131318` canvas with `#a78bfa` / `#7c3aed` violet accent |
| `daylight-light` | Daylight Light | Light | Crisp cool daylight light palette |
| `warm-paper` | Warm Paper | Light | Warm editorial paper light palette |
| `catppuccin-mocha` | Catppuccin Mocha | Dark | Official Catppuccin Mocha with Mauve accent |
| `catppuccin-latte` | Catppuccin Latte | Light | Official Catppuccin Latte |
| `tokyo-night` | Tokyo Night | Dark | Classic Tokyo Night storm palette |
| `gruvbox-dark` | Gruvbox Dark | Dark | Warm retro Gruvbox Dark |
| `gruvbox-light` | Gruvbox Light | Light | Warm parchment Gruvbox Light |
| `nord` | Nord | Dark | Arctic Polar Night & Frost palette |
| `dracula` | Dracula | Dark | Classic Dracula dark palette |
| `everforest-dark` | Everforest Dark | Dark | Soft organic green Everforest Dark Medium |
| `rose-pine` | Rosé Pine | Dark | Muted Soho Rosé Pine palette |
| `editorial-dark` | Editorial Dark | Dark | Calm RTT-inspired zero-canvas-fill dark with 4-step neutral contrast |
| `editorial-light` | Editorial Light | Light | Calm RTT-inspired zero-canvas-fill light with 4-step neutral contrast |

## Custom Drop-in `.toml` Themes

Place `.toml` files in your shared BiteFoundry themes folder (`<config_dir>/bitefoundry/themes/`) or an app-specific themes folder (`<app_config_dir>/themes/`). Later directories override earlier ones, and naming a file after a built-in (e.g. `nord.toml`) overrides that built-in in-place.

```toml
name = "Solarized Ink"
base = "midnight-dark" # optional; defaults to "default" (terminal inherit)
is_light = false       # optional; inherits from base

[palette]
base03 = "#002b36"
base02 = "#073642"
base1  = "#93a1a1"
cyan   = "#2aa198"
yellow = "#b58900"

[roles]
bg_canvas = "base03"
bg_sidebar = "base02"
fg_primary = "base1"
accent = "cyan"
warning = "yellow"
border-focus = "cyan"
```

## License

MIT — see [LICENSE](LICENSE).
