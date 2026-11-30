//! Shared leaf TUI chrome, Korean 2-beolsik IME normalizer, CJK-safe modal guards,
//! and panic-safe DEC 2026 terminal lifecycle primitives for BiteFoundry TUI apps.
//!
//! # Modules
//!
//! - [`text`]: CJK/emoji display-width truncation (`truncate_width`, `middle_truncate`),
//!   soft word wrapping (`wrap_plain_text`), thousands formatting (`format_thousands`),
//!   and sticky list viewport clamping (`selection_offset`).
//! - [`guard`]: CJK wide-glyph border corruption guard (`clear_box_area`), centered
//!   modal layout (`centered_modal_rect`), and `u16::MAX` Ratatui buffer overflow guard
//!   (`is_safe_terminal_area`).
//! - [`ime`]: Korean 2-beolsik Hangul jamo command-key normalization (`normalize_ime_char`,
//!   `normalize_ime_key`), `KeyEventKind::Release` filtering (`is_actionable_key`), and
//!   Windows European AltGr-safe character extraction (`printable_text_char`).
//! - [`frame`]: Single outer rounded hairline frame with border-embedded tabs & clickable
//!   hints (`FrameStyles`, `FrameTab`, `FrameHint`, `FrameHeader`, `draw_rounded_frame`),
//!   hairline section headers (`render_section_header`), vertical pane dividers
//!   (`paint_vertical_divider`), and responsive right-aligned keycap hint bars
//!   (`render_responsive_keycap_hints`).
//! - [`terminal`]: Nesting-safe DEC Mode 2026 synchronized update guard (`SyncGuard`),
//!   safe synchronized draw wrapper (`draw_synchronized`), panic-safe terminal teardown
//!   (`restore_terminal_best_effort`, `install_panic_hook`), RAII terminal session guard
//!   (`TerminalGuard`), Windows ConPTY paste-burst coalescer (`PasteBurstDetector`),
//!   zero-wakeup OS-blocking terminal event reader (`EventReader`), and frame pacing /
//!   dual-bounded event batching helpers (`FramePacer`, `FRAME_MIN_INTERVAL`,
//!   `BATCH_TIME_CAP`, `BATCH_EVENT_CAP`, `coalesce_pushed_event`, `earliest_deadline`).
//!
//! # Quick Example
//!
//! ```rust
//! use bitefoundry_theme::{editorial_light, SemanticStyles};
//! use bitefoundry_tui_chrome::{
//!     centered_modal_rect, clear_box_area, draw_rounded_frame, format_thousands,
//!     is_safe_terminal_area, normalize_ime_char, selection_offset, truncate_width,
//!     FrameHeader, FrameHint, FrameStyles, FrameTab,
//! };
//! use bitefoundry_tui_mouse::HitMap;
//! use ratatui::buffer::Buffer;
//! use ratatui::layout::Rect;
//!
//! assert_eq!(truncate_width("한글문서제목", 7), "한글문…");
//! assert_eq!(format_thousands(1234567), "1,234,567");
//! assert_eq!(selection_offset(12, 20, 5, 10), 10);
//! assert_eq!(normalize_ime_char('ㅂ'), 'q');
//!
//! let area = Rect::new(0, 0, 80, 24);
//! assert!(is_safe_terminal_area(area));
//! let modal = centered_modal_rect(area, 50, 12);
//! let mut buf = Buffer::empty(area);
//! let styles = FrameStyles::from_semantic(&SemanticStyles::new(editorial_light()));
//! let tabs = [
//!     FrameTab { index: 0, label: "Overview".to_string(), active: true },
//!     FrameTab { index: 1, label: "Details".to_string(), active: false },
//! ];
//! let hints = [FrameHint {
//!     key: "q".to_string(),
//!     label: "Quit".to_string(),
//!     button: 0u8,
//!     active: false,
//! }];
//! let header = FrameHeader {
//!     title_prefix: "Docs",
//!     mode_badge: None,
//!     tabs: &tabs,
//!     hints: &hints,
//! };
//! let mut hits = HitMap::new();
//! let inner = draw_rounded_frame(&mut buf, area, &header, &styles, None, &mut hits, |i| i, |b| b as usize + 100);
//! assert_eq!(inner, Rect::new(1, 1, 78, 22));
//! clear_box_area(&mut buf, modal);
//! ```

#![cfg_attr(not(test), deny(clippy::unwrap_used))]
#![cfg_attr(not(any(windows, unix)), forbid(unsafe_code))]

#[forbid(unsafe_code)]
pub mod frame;
#[forbid(unsafe_code)]
pub mod guard;
#[forbid(unsafe_code)]
pub mod ime;
pub mod terminal;
#[forbid(unsafe_code)]
pub mod text;

pub use frame::{
    draw_rounded_frame, paint_vertical_divider, render_responsive_keycap_hints,
    render_section_header, FrameHeader, FrameHint, FrameStyles, FrameTab,
};
pub use guard::{centered_modal_rect, clear_box_area, is_safe_terminal_area};
pub use ime::{is_actionable_key, normalize_ime_char, normalize_ime_key, printable_text_char};
pub use terminal::{
    coalesce_pushed_event, draw_synchronized, earliest_deadline, install_panic_hook,
    restore_terminal_best_effort, EventReader, FramePacer, PasteBurstDetector, SyncGuard,
    TerminalGuard, BATCH_EVENT_CAP, BATCH_TIME_CAP, FRAME_MIN_INTERVAL,
};
pub use text::{
    format_thousands, middle_truncate, selection_offset, truncate_width, wrap_plain_text,
};
