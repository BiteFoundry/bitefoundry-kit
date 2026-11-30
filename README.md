# bitefoundry-tui-preview

Shared zero-`tokio` HTML/Markdown and inline terminal image preview modals for BiteFoundry TUI applications (`teams`, `outlook`, `onenote`, `sharepoint`, `notion`, `atlassian`, `obsidian`).

Bridges [`bitefoundry-tui-chrome`](https://github.com/BiteFoundry/bitefoundry-tui-chrome), [`bitefoundry-media`](https://github.com/BiteFoundry/bitefoundry-media), [`bitefoundry-html`](https://github.com/BiteFoundry/bitefoundry-html), [`bitefoundry-theme`](https://github.com/BiteFoundry/bitefoundry-theme), [`bitefoundry-tui-mouse`](https://github.com/BiteFoundry/bitefoundry-tui-mouse), and `ratatui` with `#![forbid(unsafe_code)]` and `#![cfg_attr(not(test), deny(clippy::unwrap_used))]` enforced crate-wide.

## Modules

| Module | Key Types & Functions | Purpose |
| --- | --- | --- |
| [`html_preview`](src/html_preview.rs) | `HtmlPreviewState`, `HtmlPreviewMode`, `HtmlPreviewOutcome`, `HtmlPreviewLayout`, `CachedHtmlGraphic`, `HtmlThemeExt`, `html_theme_from_semantic`, `HtmlRenderContext`, `render_html_preview_modal`, `draw_html_preview_modal` | Interactive HTML/Markdown modal wrapping `HtmlViewSession`, semantic theme mapping, inline Halfblock/Kitty/iTerm2/Sixel graphics, scrollbar dragging, and clickable top-border pills (`[m: Raw/Rich]`, `[o: Browser]`, `[✕ Esc]`) |
| [`image_preview`](src/image_preview.rs) | `ImagePreviewState`, `ImagePreviewOutcome`, `ImagePreviewLayout`, `ImageViewportGeometry`, `compute_image_viewport`, `crop_cache_key`, `ImageRenderContext`, `render_image_preview_modal`, `draw_image_preview_modal` | Full-screen gallery image viewer with `25..=300%` zoom clamping, fit mode vs. `#crop:` zoomed viewport keys, vertical/horizontal scrollbars, protocol cycling, and clickable toolbar pills (`[←]`, `[→]`, `[-]`, `[+]`, `[Fit]`, `[Protocol]`, `[✕ Esc]`) |
| [`pixel`](src/pixel.rs) | `PixelLayerPlacement`, `mask_pixel_cells`, `rect_contains` | Pixel-layer placement bridge to `bitefoundry_media::PixelLayerTracker` and Ratatui `CellDiffOption::Skip` masking over active terminal pixel cells |

## Cargo Features

- `default = ["html-graphics"]` — enables Pure-Rust SVG/canvas inline HTML graphics (`bitefoundry-html/graphics`, `bitefoundry-media/svg-graphics`) with zero `tokio`.
- `html-js` — opts into on-demand sandboxed QuickJS-NG (`bitefoundry-html/js`) for interactive `<script>` / `on*` handlers.

## License

MIT — see [LICENSE](LICENSE).
