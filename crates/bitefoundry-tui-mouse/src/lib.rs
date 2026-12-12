//! Shared Ratatui mouse interaction engine for BiteFoundry TUI applications.
//!
//! Provides nine zero-bloat, `#![forbid(unsafe_code)]` building blocks with only
//! `ratatui-core` and `unicode-width` as dependencies:
//!
//! - [`click`]: 450ms / `±1` col multi-click detection ([`ClickTracker`], [`ClickKind`]).
//! - [`selection`]: Buffer-based universal drag text selection, highlight overlay, and
//!   self-contained RFC 4648 OSC 52 clipboard encoding ([`DragSelectionState`],
//!   [`extract_selection_text`], [`render_selection_highlight`], [`encode_osc52`],
//!   [`encode_osc52_auto`], [`encode_osc52_with_tmux`]).
//! - [`divider`]: Pane divider drag resizing and generous grab rects ([`PaneDividerDrag`],
//!   [`divider_hit_rect`], [`horizontal_divider_hit_rect`]).
//! - [`scrollbar`]: Scrollbar thumb geometry, track click classification, thumb dragging, and
//!   minimal buffer rendering ([`ScrollbarGeom`], [`ScrollbarAction`], [`ScrollbarDrag`],
//!   [`ScrollbarStyle`], [`render_scrollbar`]), plus the transposed horizontal variant
//!   ([`HorizontalScrollbarGeom`], [`render_horizontal_scrollbar`]).
//! - [`hitmap`]: Generic per-frame screen rectangle hit map with z-order precedence ([`HitMap`]).
//! - [`hover`]: Frame-coalesced pointer hover tracking and VT mouse capture sequences
//!   ([`HoverState`], [`VT_ENABLE_MOUSE_SGR`], [`VT_ENABLE_MOUSE_ANY`], [`VT_DISABLE_MOUSE`]).
//! - [`links`]: Per-frame clickable URL / mention hit-testing ([`LinkHitMap`]).
//! - [`cursor`]: CJK- and soft-wrap-aware click-to-cursor byte offset math
//!   ([`visual_col_to_byte_offset`], [`wrapped_click_to_byte_offset`]).
//! - [`drag_drop`]: Generic item drag-and-drop & reorder state machine, drop-zone classification,
//!   edge auto-scroll, and CJK-safe overlay renderers ([`DragDropState`], [`DropFeedback`],
//!   [`DropPosition`], [`DragStep`], [`DragDropOutcome`], [`VerticalZone`],
//!   [`classify_vertical_drop`], [`auto_scroll_delta`], [`render_drop_indicator`],
//!   [`render_drag_ghost`], [`render_drag_drop_overlay`]).
//!
//! # Quick Example
//!
//! ```rust
//! use std::time::{Duration, Instant};
//! use ratatui_core::buffer::Buffer;
//! use ratatui_core::layout::{Position, Rect};
//! use ratatui_core::style::Style;
//! use bitefoundry_tui_mouse::{
//!     ClickKind, ClickTracker, DragDropOutcome, DragDropState, DragSelectionState, DragStep,
//!     DropFeedback, DropPosition, HitMap, HoverState, LinkHitMap, ScrollbarDrag, ScrollbarGeom,
//!     ScrollbarStyle, encode_osc52_with_tmux, extract_selection_text, render_drag_drop_overlay,
//!     render_scrollbar, wrapped_click_to_byte_offset,
//! };
//!
//! // 1. Multi-click detection with injectable Instant.
//! let mut clicks = ClickTracker::new();
//! let t0 = Instant::now();
//! assert_eq!(clicks.record_at(Position::new(5, 2), t0), ClickKind::Single);
//! assert_eq!(
//!     clicks.record_at(Position::new(6, 2), t0 + Duration::from_millis(200)),
//!     ClickKind::Double
//! );
//!
//! // 2. Scroll-aware persistent drag selection with CJK wide-char safety.
//! let mut buf = Buffer::empty(Rect::new(0, 0, 20, 2));
//! buf.set_string(0, 0, "안녕 TUI!", Style::default());
//! let pane = Rect::new(0, 0, 20, 2);
//! let mut sel = DragSelectionState::default();
//! sel.on_down_at(pane, Position::new(0, 0), 0);
//! sel.record_viewport(&buf, 0);
//! assert!(sel.on_drag_at(Position::new(8, 0), 0));
//! assert!(sel.on_up_at(Position::new(8, 0), 0));
//! assert!(sel.has_selection());
//! assert_eq!(sel.selected_text().as_deref(), Some("안녕 TUI!"));
//! assert_eq!(extract_selection_text(&buf, pane, Position::new(0, 0), Position::new(8, 0)), "안녕 TUI!");
//!
//! // 3. Generic z-order hit map, hover coalescing, and inline link lookup.
//! let mut hits = HitMap::new();
//! hits.add_line(0, 0, 20, "row-0");
//! assert_eq!(hits.hit(5, 0), Some("row-0"));
//! let mut hover = HoverState::new();
//! assert!(hover.set_coords(3, 1));
//! assert!(!hover.set_coords(3, 1));
//! let mut links = LinkHitMap::new();
//! links.add_span(2, 1, 10, "https://bitefoundry.dev");
//! assert_eq!(links.hovered_url(hover.pos), Some("https://bitefoundry.dev"));
//!
//! // 4. Minimal scrollbar rendering, one-call scrollbar click handling, and CJK click-to-cursor.
//! let geom = ScrollbarGeom::new(Rect::new(19, 0, 1, 2), 10, 2, 0);
//! render_scrollbar(&mut buf, geom, Style::default(), Style::default(), ScrollbarStyle::BareHairline);
//! let mut sdrag = ScrollbarDrag::new();
//! assert_eq!(sdrag.handle_click(0_u8, geom, 1), Some(geom.page_step()));
//! assert!(encode_osc52_with_tmux("안녕", true).starts_with("\x1bPtmux;"));
//! assert_eq!(wrapped_click_to_byte_offset("한글a", 3, 0, 1, 0), 3);
//!
//! // 5. Generic item drag-and-drop & overlay rendering.
//! let mut dnd = DragDropState::new();
//! dnd.begin_pending("card-1", "카드 1", Position::new(2, 0));
//! assert_eq!(dnd.on_drag(Position::new(4, 0)), DragStep::Activated);
//! dnd.set_feedback(Some(DropFeedback::valid(
//!     DropPosition::Into("col-done"),
//!     Rect::new(0, 1, 20, 1),
//!     "Done",
//! )));
//! render_drag_drop_overlay(&mut buf, &dnd, Style::default(), Style::default(), Style::default());
//! assert_eq!(
//!     dnd.on_up(Position::new(4, 1)),
//!     DragDropOutcome::Dropped {
//!         payload: "card-1",
//!         target: DropPosition::Into("col-done"),
//!     }
//! );
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod click;
pub mod cursor;
pub mod divider;
pub mod drag_drop;
pub mod hitmap;
pub mod hover;
pub mod links;
pub mod scrollbar;
pub mod selection;

pub use click::{
    ClickKind, ClickTracker, DEFAULT_CLICK_WINDOW, DEFAULT_MAX_COL_DELTA, DEFAULT_MAX_ROW_DELTA,
};
pub use cursor::{visual_col_to_byte_offset, visual_row_count, wrapped_click_to_byte_offset};
pub use divider::{divider_hit_rect, horizontal_divider_hit_rect, PaneDividerDrag};
pub use drag_drop::{
    auto_scroll_delta, classify_vertical_drop, render_drag_drop_overlay, render_drag_ghost,
    render_drop_indicator, DragDropOutcome, DragDropState, DragStep, DropFeedback, DropPosition,
    VerticalZone, DRAG_DROP_THRESHOLD,
};
pub use hitmap::HitMap;
pub use hover::{
    write_disable_mouse, write_enable_mouse_any, write_enable_mouse_sgr, HoverState,
    VT_DISABLE_MOUSE, VT_ENABLE_MOUSE_ANY, VT_ENABLE_MOUSE_SGR,
};
pub use links::LinkHitMap;
pub use scrollbar::{
    render_horizontal_scrollbar, render_scrollbar, HorizontalScrollbarGeom, ScrollbarAction,
    ScrollbarDrag, ScrollbarGeom, ScrollbarStyle,
};
pub use selection::{
    encode_osc52, encode_osc52_auto, encode_osc52_tmux, encode_osc52_with_tmux,
    extract_selection_text, normalize_range, render_selection_highlight, DragSelectionState,
    DRAG_ACTIVATION_THRESHOLD,
};
