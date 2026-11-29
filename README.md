# bitefoundry-tui-chrome

Shared leaf TUI chrome, Korean 2-beolsik IME normalizer, CJK-safe modal guards, and panic-safe DEC 2026 terminal lifecycle primitives for BiteFoundry TUI applications.

Designed to stay ultra-lean (zero `tokio`, `reqwest`, `serde`, or standalone `crossterm` — reusing `ratatui::crossterm`), with `#![cfg_attr(not(test), deny(clippy::unwrap_used))]` and `unsafe` strictly confined to `#[cfg(windows)]` inside `src/terminal/win_console.rs`.

## Modules

| Module | Key Types & Functions | Purpose |
| --- | --- | --- |
| [`text`](src/text.rs) | `truncate_width`, `middle_truncate`, `format_thousands`, `selection_offset`, `wrap_plain_text` | CJK/emoji display-width truncation, soft word wrapping, thousands formatting, and sticky viewport clamping |
| [`guard`](src/guard.rs) | `clear_box_area`, `centered_modal_rect`, `is_safe_terminal_area` | CJK wide-glyph border corruption guard, centered modal layout, and `u16::MAX` Ratatui buffer overflow guard |
| [`ime`](src/ime.rs) | `normalize_ime_char`, `normalize_ime_key`, `is_actionable_key`, `printable_text_char` | Korean 2-beolsik Jamo→QWERTY command-mode normalization, `KeyEventKind::Release` filtering, and Windows AltGr support |
| [`frame`](src/frame.rs) | `FrameStyles`, `FrameTab`, `FrameHint`, `FrameHeader`, `draw_rounded_frame`, `render_section_header`, `paint_vertical_divider`, `render_responsive_keycap_hints` | Single outer rounded frame with border-embedded tabs/hints, hairline section headers, vertical dividers, and responsive keycap bars |
| [`terminal`](src/terminal/mod.rs) | `SyncGuard`, `draw_synchronized`, `restore_terminal_best_effort`, `install_panic_hook`, `TerminalGuard`, `PasteBurstDetector` | Nesting-safe DEC Mode 2026 synchronized rendering, panic-safe terminal teardown, Windows ConPTY QuickEdit management, and paste-burst coalescing |

## License

MIT — see [LICENSE](LICENSE).
