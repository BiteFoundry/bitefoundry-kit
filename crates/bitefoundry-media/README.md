# bitefoundry-media

Shared terminal image preview engine for BiteFoundry Rust TUI & CLI apps (`obsidian`, `atlassian`, `teams`, `outlook`, `onenote`, `sharepoint`, `notion`).

## Features

- **Multi-protocol terminal rendering**:
  - **Kitty Graphics Protocol** (single-axis constraining dimension `c=` or `r=` so native aspect ratio is preserved; source held at the placement's pixel size, 2x while the cell size is unprobed; chunked APC transfer; fixed preview placement ID delete sequences)
  - **iTerm2 Inline Images** (`OSC 1337` with TUI `doNotMoveCursor=1` and CLI stdout modes)
  - **Sixel (`DCS q`)** with fast exact-palette path (<= 256 colors), flat 32K 5-5-5 RGB histogram median-cut quantization, lazily-populated 5-5-5 perceptual Redmean LUT, serpentine Q4 fixed-point Floyd-Steinberg dithering with flat-region noise suppression, and 6-pixel-band-safe cropping
  - **Truecolor Unicode Half-Blocks (`▀` U+2580)** for `ratatui::text::Line` and 24-bit ANSI stdout, with span run-coalescing and cell-pixel aspect-ratio correction
- **Viewport-cropped scrolling & zooming**: placement-resolution cropping for Kitty/iTerm2 and pre-quantized indexed slicing for Sixel via `RenderedTerminalImage::viewport_pixel_payload` and O(1) `viewport_pixel_dims` / `viewport_cell_dims`
- **Terminal capability & cell-pixel probing**:
  - Timeout-bounded (`150ms`) `CSI 16t` / `CSI 14t` / Kitty `a=q` / DA1 `;4` probing
  - Safe Windows ConPTY VT input RAII restore (never clobbers QuickEdit / mouse capture)
  - POSIX `poll` + `read` non-blocking stdin reader
  - Multiplexer (`TMUX`, `STY`) and StackBite PTY seat guards
- **Content sniffing & optional pure-Rust SVG rasterization**:
  - HTML spoofing rejection, SVG sniffing, `data:image/*` URI decoding
  - Optional `svg-graphics` feature (`resvg`) for native SVG rasterization
  - Optional `serde` feature for `ImageProtocolPreference` TOML/JSON serialization
- **Bounded memory cache**: `DecodedImageCache` enforcing both byte-budget and entry-count limits
- **TUI pixel-layer reconciliation (`pixel_layer`)**: zero-`tokio` `PixelLayerTracker`, `PixelReconcilePlan`, `#crop:` key parser (`parse_pixel_key`), status-row clamping (`clamp_pixel_rect_above_status`), Ratatui `CellDiffOption::AlwaysUpdate` invalidation (`mark_always_update_rects`), global Kitty teardown helpers (`flush_kitty_cleanup_if_used`), and deterministic erase/emit helpers (`erase_pixel_plan`, `emit_pixel_payloads`, `reconcile_and_emit_pixels`)

## Cargo Features

| Feature | Default | Description |
| --- | --- | --- |
| `serde` | Yes | Enables `Serialize` / `Deserialize` on `ImageProtocolPreference` |
| `svg-graphics` | Yes | Enables pure-Rust SVG rasterization via `resvg` |

## License

MIT
