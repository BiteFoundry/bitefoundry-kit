# BiteFoundry Kit Catalog

> Check this catalog and [`examples/skeleton`](examples/skeleton) before writing any shared helper or scaffolding a new BiteFoundry app.

## Crates at a Glance

| Crate | Purpose | Use When |
|---|---|---|
| `bitefoundry-runtime` | Terminal sanitization, verified GitHub Releases self-updater, cross-platform local IPC daemon, TLS extra-CA trust, sync backoff/circuit-breaker, CLI runtime helpers, desktop URL/file open & PDF print (`desktop`), synchronous `FileStamp` tracker (`watch`) | Every CLI/TUI app; enable only needed features (`updater`, `daemon`, `tls`, `tls-ws`, `sync`, `cli`, `desktop`) |
| `bitefoundry-auth` | OAuth2 PKCE + loopback callback, OS keyring/`0600` token store, external token brokers, JWT diagnostics, optional M365 Entra ID auth (`m365`) | Any app managing OAuth/API tokens or Microsoft 365 login |
| `bitefoundry-sqlite` | Non-ORM SQLite WAL setup, serialized writer + bounded reader pool, `user_version` migrations, FTS5 (`trigram`/`unicode61`) + CJK `LIKE` fallback | Local caching, offline indexes, and full-text search |
| `bitefoundry-serve` | Hardened loopback-first Axum `0.8` HTTP server middleware, graceful shutdown, and opt-in stateless Streamable HTTP `/mcp` router (`mcp` feature) | Exposing a local REST/HTTP API or Streamable HTTP `/mcp` endpoint from a BiteFoundry app |
| `bitefoundry-mcp` | JSON-RPC 2.0 MCP server framework (stdio framing + shared `dispatch_request`), strict `Args` validation, `with_warning(s)`, and warnings-preserving output truncation | Exposing BiteFoundry tools to AI agents over MCP stdio or HTTP |
| `bitefoundry-theme` | Semantic theme tokens, 16 built-in palettes, OSC 11 dark/light detection, color quantization, `BrandAccent`, TOML theme loader, live-preview theme picker | Consistent theming across all Ratatui apps |
| `bitefoundry-tui-mouse` | Multi-click tracker, buffer drag text selection + OSC 52, pane divider resize, scrollbar drag/render, z-order `HitMap`, hover, links, CJK click-to-cursor, drag-and-drop | Full mouse interaction in Ratatui apps |
| `bitefoundry-tui-chrome` | Outer rounded frame, Korean 2-beolsik IME, CJK-safe modals, confirmation modal, action registry + `which-key`, toast/task board, render caches, ANSI print, icons, DEC 2026 terminal lifecycle | Core TUI shell chrome, modals, key handling, and terminal lifecycle |
| `bitefoundry-html` | Native interactive HTML & CommonMark/GFM Markdown renderer, rich AST ingress, strict content sniffer, optional QuickJS sandbox (`js`), SVG/canvas graphics (`graphics`), lazy localhost server (`serve`) | Rendering rich HTML/Markdown documents or sniffing untrusted attachments |
| `bitefoundry-media` | Terminal inline image engine (Kitty, iTerm2, Sixel, Truecolor half-blocks), ConPTY/POSIX probing, bounded decode cache, pixel-layer reconciliation | Displaying inline images in CLI stdout or TUI panes |
| `bitefoundry-pixel-ui` | Opt-in HiDPI drawing surfaces (`PixelSurface`, `DrawCtx`, `TextShapeCache`), glyph rendering, terminal image compositor (`PixelCompositor`), and studio widgets (`ContextMenu`, `OverlayScrollbars`, `Toast`, `paint_theme_picker_pixel`) | Building cell-aligned HiDPI studio UIs over Kitty/iTerm2/Sixel |
| `bitefoundry-tui-preview` | Zero-`tokio` HTML/Markdown and inline image preview modals bridging `tui-chrome`, `media`, `html`, `theme`, and `tui-mouse` | Drop-in document and attachment preview overlays in TUI apps |

## Already Implemented — Do Not Duplicate

Before creating a local module in an app, reuse these existing primitives:

- **Self-updater** — `bitefoundry_runtime::updater` (`UpdaterConfig`, `check_or_apply_update`, `verify_sha256_sums`, atomic Windows/Unix binary replacement).
- **Atomic config & credential persistence** — `bitefoundry_runtime::write_atomic_config` for non-secret `config.toml` (preserves valid dotfiles symlinks, rejects broken/directory links) and `bitefoundry_auth::write_atomic_0600` for credentials (refuses symlinks, enforces `0600` on Unix).
- **URL validation** — `bitefoundry_runtime::is_http_url` checks HTTP(S) URLs. `is_openable_url` also accepts addressed `mailto:` links for OS opening.
- **Atomic file replacement** — `bitefoundry_runtime::write_atomic_no_follow` syncs and replaces a file while rejecting existing symlinks in the path. Use it in directories you control.
- **Preview footer shortcuts** — `ImagePreviewState` exposes `show_open_hint` and `show_save_hint`. `HtmlPreviewState` exposes `show_browser_hint` and `show_copy_hint`. All default to `true` and have corresponding `with_*_hint(bool)` builders.
- **Destructive confirmation modal** — `bitefoundry_tui_chrome::confirm` (`ConfirmSpec`, `ConfirmFriction::DestructiveUppercaseY` requiring `Shift+Y`, `render_confirm_modal`).
- **Toast queue & background task tracker** — `bitefoundry_tui_chrome::toast` (`ToastQueue`, `Toast`, `ToastLevel`, `TaskBoard`, `STALE_TASK_AFTER`).
- **Theme engine & live-preview picker** — `bitefoundry_theme::picker` (`ThemePickerState`, `draw_theme_picker`), `SemanticStyles`, `BrandAccent`, and hybrid tonal surface helpers (`supports_tonal_surfaces`, `sidebar_surface_bg`, `bar_surface_bg`, `elevated_surface_bg`, `pill_surface_bg`, `scrim_colors`, `app_dot_color`, `surface_pill_style`, `accent_rail_style`).
- **Modern TUI v2 borderless chrome & modal cards** — `bitefoundry_tui_chrome::frame` (`draw_surface_frame`, `draw_borderless_top_bar`, `draw_pane_header`, `draw_surface_pill`, `draw_surface_chip`, `draw_elevated_card`, `apply_backdrop_scrim`, `paint_accent_row`, `fill_surface`).
- **Fixed desktop-font masthead slots** — `bitefoundry_media::typography` (`FontRole`, `TypoSlot`, `TypographyPreference` off/sans/serif, `render_typo_slot`, `prewarm_fonts`, `warm_fonts_blocking`, `fonts_ready`) for opt-in non-scrolling document/email title mastheads over Sixel/Kitty/iTerm2 with stack-scoped CJK font resolution, emoji/bidi gates, and native fallback.
- **Windows-safe filename sanitization & atomic unique files** — `bitefoundry_runtime::{sanitize_filename, sanitize_filename_with_extra_forbidden, is_windows_reserved_name, create_unique_file}` (cross-platform Windows reserved device/superscript names, Bidi/Tag stripping, 200B UTF-8 truncation, single-leaf `O_CREAT|O_EXCL`).
- **CLI inline / file / stdin text input** — `bitefoundry_runtime::cli::{read_text_input, read_required_text_input}` (`cli` feature; mutually exclusive inline vs file/`-` stdin with single leading BOM strip).
- **HTTP security middleware & opt-in `/mcp`** — `bitefoundry_serve` (`harden_router`, DNS-rebinding `Host` guard, `Origin`/`Sec-Fetch-Site` CSRF guard, constant-time Bearer/`x-api-key` auth, exact-origin CORS, and stateless Streamable HTTP `mcp_router`/`default_http_mcp_config` under `mcp` feature).
- **MCP server safety gates** — `bitefoundry_mcp` (8 MiB bounded stdio framing via `MAX_RPC_LINE_BYTES`, `OnceCell` `LazyMcpHandler`, `--read-only` via `ReadOnlyPolicy`, `"confirm": true` via `Args::required_true`, `ToolCallOutput::with_warning(s)`, and `dispatch_request` / `dispatch_request_with_read_only_message` for transport-specific read-only reasons).
- **Desktop URL/file open, PDF print & synchronous file-stamp watch** — `bitefoundry_runtime::desktop` (`desktop` feature: `can_launch_desktop`, `open_external_url`, `open_local_file`, `print_pdf`, `DesktopError`) and `bitefoundry_runtime::watch` (`FileStamp`, `FileStampTracker`).
- **Horizontal scrollbars & horizontal pane dividers** — `bitefoundry_tui_mouse::{HorizontalScrollbarGeom, render_horizontal_scrollbar, horizontal_divider_hit_rect}` (reusing `ScrollbarDrag<Id>` via `as_transposed()` and `PaneDividerDrag<Id>`) and `bitefoundry_tui_chrome::paint_horizontal_divider`.
- **Dirty-band terminal pixel streaming & direct-RGBA half-blocks** — `bitefoundry_media::{CanvasBandGeom, KITTY_BAND_ROWS, KITTY_BAND_ID_BASE, encode_png_rgba_fast, encode_kitty_band_rgba, emit_kitty_dirty_bands, encode_iterm2_rgba, sixel_band_rows, SixelStrip, compute_dirty_sixel_strip, emit_sixel_strip, render_halfblocks_rgba, halfblock_lines_to_ansi}`.
- **Korean 2-beolsik inline composer, line editing & context menu separators/hits** — `bitefoundry_tui_chrome::{HangulComposer, ComposeResult, edit_line}` and `ContextMenuItem::separator()` / `ContextMenuState::item_hit_rects()`.
- **Studio live collaboration** — `bitefoundry_runtime::live_watch` (`studio-watch` feature: `LiveWatcher`, `ExternalChangeTracker`), `bitefoundry_runtime::secret_file` (`0600` atomic state files), and `bitefoundry_serve::studio_bridge` (`StudioBridge`, `fetch_selection`, `post_goto`, `trim_text_preview`).
- **Native-path `--root` boundary & link checks** — `bitefoundry_runtime::path_scope` (`PathScope`, `ScopeError`, `check_unlinked`, `is_link_metadata`, `has_parent_dir`, `ends_with_separator`, `strip_trailing_separators`) keeps native `PathBuf` values, steps up only on `NotFound`, checks `OutsideRoot` before optional `ParentTraversal`, and rejects symlinks / Windows reparse points below `stop_at`.
- **Scroll-preserving multiline draw & drag offset** — `bitefoundry_tui_chrome::editor::{Editor, MultilineRender, draw_multiline_wrapped}` plus `Editor::{scroll, set_scroll, reset_scroll, drag_offset}` keep wrapped viewport scroll across frames without thread-local state while leaving `Editor::draw` / `Editor::click` unchanged.
- **Pixel-mode live-preview theme picker** — `bitefoundry_pixel_ui::{paint_theme_picker_pixel, ThemePickerLabels}` renders `ThemePickerState` onto `DrawCtx` reusing `ThemePickerLayout` (including `Color::Reset` -> `sidebar_surface_bg()` fallback and 1px swatch rings).

## Generated Crate Index

> Auto-generated by `node scripts/sync-catalog.mjs`. Do not edit between the markers below.

<!-- BEGIN_CATALOG_INDEX -->
| Crate | Features | Public Modules (`src/lib.rs`) | Description |
|---|---|---|---|
| `bitefoundry-auth` | `m365` | `external`, `jwt`, `pkce`, `store`, `m365` | Hardened OAuth2 PKCE, OS keyring/0600 token storage, external token brokers, JWT diagnostics, and Microsoft 365 Entra ID auth for BiteFoundry apps |
| `bitefoundry-html` | `js` (default), `serve` (default), `graphics` (default) | `canvas`, `dom`, `graphics`, `js`, `layout`, `markdown`, `render`, `rich_ast`, `serve`, `session`, `sniff` | Shared native interactive HTML renderer, semantic rich AST ingress parser, on-demand sandboxed QuickJS runtime, content sniffer, and lazy localhost Axum server for BiteFoundry terminal apps |
| `bitefoundry-mcp` | — | `args`, `catalog`, `error`, `protocol`, `server`, `tool` | Shared stdio JSON-RPC 2.0 Model Context Protocol (MCP) server framework for BiteFoundry apps |
| `bitefoundry-media` | `serde` (default), `svg-graphics` (default) | `cache`, `contact_sheet`, `halfblock`, `kitty`, `pixel_layer`, `probe`, `protocol`, `render`, `sixel`, `sniff`, `typography`, `win_console` | Shared terminal image preview engine (Kitty, iTerm2, Sixel, Halfblock, ConPTY/POSIX probing) for BiteFoundry Rust TUI apps |
| `bitefoundry-pixel-ui` | — | `compositor`, `surface`, `widgets` | Opt-in HiDPI drawing surfaces, glyph rendering, terminal image compositor and studio widgets for BiteFoundry TUI apps |
| `bitefoundry-runtime` | `updater` (default), `daemon` (default), `tls`, `tls-ws`, `sync`, `cli`, `desktop`, `studio-watch` | `path_scope`, `safe_text`, `util`, `watch`, `updater`, `daemon`, `secret_file`, `live_watch`, `tls`, `sync`, `cli`, `desktop` | Shared terminal sanitization, verified GitHub Releases self-updater, cross-platform local IPC daemon, TLS extra-CA trust, sync backoff/circuit-breaker, and CLI runtime primitives for BiteFoundry Rust CLI/TUI apps |
| `bitefoundry-serve` | `mcp` | `auth`, `config`, `error`, `guard`, `mcp`, `server`, `studio_bridge` | Hardened loopback-first Axum HTTP server security middleware (DNS-rebinding Host guard, Origin/Sec-Fetch-Site CSRF guard, constant-time Bearer/x-api-key auth, exact-origin CORS, structured JSON errors, and graceful shutdown) for BiteFoundry apps |
| `bitefoundry-sqlite` | `bundled` | `fts`, `pool`, `pragma` | Shared non-ORM SQLite WAL, reader-pool, migration, and FTS5 helper for BiteFoundry apps |
| `bitefoundry-theme` | `osc11` (default) | `builtin`, `color`, `loader`, `osc11`, `picker`, `styles`, `tokens` | Shared semantic theme tokens, 16 curated palettes, OSC 11 auto dark/light detection, TrueColor->256->16 quantizer, BrandAccent DNA overlays, drop-in TOML theme loader, and CJK-safe live-preview Ratatui Theme Picker for BiteFoundry TUI apps |
| `bitefoundry-tui-chrome` | — | `ansi`, `cache`, `cell_diff`, `confirm`, `editor`, `frame`, `guard`, `icons`, `ime`, `modals`, `registry`, `terminal`, `text`, `toast` | Shared leaf TUI chrome, Korean 2-beolsik IME, CJK-safe modals, toast/task tracking, frame LRU caches, and panic-safe DEC 2026 terminal lifecycle primitives for BiteFoundry apps |
| `bitefoundry-tui-mouse` | — | `click`, `cursor`, `divider`, `drag_drop`, `hitmap`, `hover`, `links`, `scrollbar`, `selection` | Shared Ratatui mouse interaction engine (multi-click, buffer drag text selection + OSC 52, pane divider resize, scrollbar drag & renderer, generic hit map, hover coalescing, link hit-testing, CJK click-to-cursor, and item drag-and-drop) for BiteFoundry TUI apps |
| `bitefoundry-tui-preview` | `html-js`, `html-graphics` (default) | `html_preview`, `image_preview`, `pixel` | Shared zero-tokio HTML/Markdown and inline terminal image preview modals bridging bitefoundry-tui-chrome, bitefoundry-media, bitefoundry-html, bitefoundry-theme, and bitefoundry-tui-mouse for BiteFoundry TUI apps |
<!-- END_CATALOG_INDEX -->
