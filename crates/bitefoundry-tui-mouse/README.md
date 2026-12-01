# bitefoundry-tui-mouse

Shared Ratatui mouse interaction engine for BiteFoundry TUI applications (`teams`, `outlook`, `atlassian`, `obsidian`, `onenote`, `sharepoint`, `notion`).

Designed to add desktop-grade mouse parity across all 7 apps with **zero extra transitive crates** (only `ratatui-core = "0.1"` and `unicode-width = "0.2"` — seamlessly interoperable with `ratatui = "0.30"`), `#![forbid(unsafe_code)]`, and `#![cfg_attr(not(test), deny(clippy::unwrap_used))]`.

## Modules

| Module | Key Types & Functions | Purpose |
| --- | --- | --- |
| [`click`](src/click.rs) | `ClickTracker`, `ClickKind` | 450ms / `±1` col multi-click (`Single`, `Double`, `Triple`) with injectable `Instant` |
| [`selection`](src/selection.rs) | `DragSelectionState`, `extract_selection_text`, `render_selection_highlight`, `encode_osc52`, `encode_osc52_tmux`, `encode_osc52_with_tmux`, `encode_osc52_auto` | Pane-clamped Ratatui `Buffer` drag selection with CJK/emoji wide-glyph handling and self-contained TMUX-aware OSC 52 clipboard encoding |
| [`divider`](src/divider.rs) | `PaneDividerDrag<Id>`, `divider_hit_rect` | Live pane divider drag resize (left- or right-anchored) with generous 1..3-cell hit rects |
| [`scrollbar`](src/scrollbar.rs) | `ScrollbarGeom`, `ScrollbarAction`, `ScrollbarDrag<Id>` (`handle_click`, `handle_action`), `ScrollbarStyle`, `render_scrollbar` | Scrollbar thumb geometry, one-call track click / thumb grab handling, proportional thumb drag, and minimal buffer rendering |
| [`hitmap`](src/hitmap.rs) | `HitMap<T>` | Generic per-frame screen rectangle hit map with reverse-order (last-painted-wins) precedence |
| [`hover`](src/hover.rs) | `HoverState`, `VT_ENABLE_MOUSE_SGR`, `VT_ENABLE_MOUSE_ANY`, `VT_DISABLE_MOUSE` | Frame-coalesced pointer hover state, `Alt+M` mouse capture toggle, and VT mouse sequences |
| [`links`](src/links.rs) | `LinkHitMap` | Per-frame clickable inline URL, wiki-link, and `@mention` hit-testing |
| [`cursor`](src/cursor.rs) | `visual_col_to_byte_offset`, `wrapped_click_to_byte_offset`, `visual_row_count` | CJK- and soft-wrap-aware click-to-cursor UTF-8 byte offset calculation |
| [`drag_drop`](src/drag_drop.rs) | `DragDropState<P, T>`, `DropFeedback<T>`, `DropPosition<T>`, `DragStep`, `DragDropOutcome<P, T>`, `VerticalZone`, `classify_vertical_drop`, `auto_scroll_delta`, `render_drop_indicator`, `render_drag_ghost`, `render_drag_drop_overlay` | Generic item drag-and-drop & reorder state machine with 2-cell drag threshold, drop-zone classification, edge auto-scroll, and CJK-safe overlay renderers |

## License

MIT — see [LICENSE](LICENSE).
