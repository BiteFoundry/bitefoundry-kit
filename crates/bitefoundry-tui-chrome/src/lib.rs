//! Shared leaf TUI chrome, Korean 2-beolsik IME normalizer, CJK-safe modal guards,
//! intentional-friction confirmation modals, single-source-of-truth action registry &
//! `which-key` leader popups, ANSI print serialization, Unicode/ASCII icon sets, and
//! panic-safe DEC 2026 terminal lifecycle primitives for BiteFoundry TUI apps.
//!
//! # Modules
//!
//! - [`text`]: CJK/emoji display-width truncation (`truncate_width`, `middle_truncate`),
//!   soft word wrapping (`wrap_plain_text`), thousands formatting (`format_thousands`),
//!   and sticky list viewport clamping (`selection_offset`).
//! - [`guard`]: CJK wide-glyph border corruption guard (`clear_box_area`), Ratatui diff
//!   force-repaint guard (`mark_always_update_rects`), centered modal layout
//!   (`centered_modal_rect`), and `u16::MAX` Ratatui buffer overflow guard
//!   (`is_safe_terminal_area`).
//! - [`ime`]: Korean 2-beolsik Hangul jamo command-key normalization (`normalize_ime_char`,
//!   `normalize_ime_key` including shifted jamo uppercase promotion), `KeyEventKind::Release`
//!   filtering (`is_actionable_key`), Windows European AltGr-safe character extraction
//!   (`printable_text_char`), and in-app 2-beolsik Hangul composition for single-line inputs
//!   (`HangulComposer`, `ComposeResult`, `edit_line`).
//! - [`editor`]: [`Editor`] for inline Hangul composition, CJK-aware clicks, and
//!   single-line or wrapped multiline drafts. Applications choose the IME toggle.
//! - [`cell_diff`]: [`write_chrome`] emits changed terminal runs and [`fit_cols_with`]
//!   clips and pads sanitized text to a display width.
//! - [`frame`]: Single outer rounded hairline frame with border-embedded tabs & clickable
//!   hints (`FrameStyles`, `FrameTab`, `FrameHint`, `FrameHeader`, `draw_rounded_frame`),
//!   hairline section headers (`render_section_header`), pane dividers
//!   (`paint_vertical_divider`, `paint_horizontal_divider`), and responsive right-aligned keycap hint bars
//!   (`render_responsive_keycap_hints`).
//! - [`confirm`]: Intentional-friction confirmation modal (`ConfirmFriction`,
//!   `ConfirmOutcome`, `ConfirmSpec`, `ConfirmModalLayout`, `render_confirm_modal`,
//!   `render_confirm_modal_with_layout`) with strict `Shift+Y` confirmation for irreversible
//!   remote mutations.
//! - [`registry`]: Single-source-of-truth action registry (`ActionDescriptor`,
//!   `ActionRegistry`), grouped `? Help` modal (`HelpModalConfig`, `render_help_modal`),
//!   and `which-key` leader-chord popup (`LeaderState`, `WHICH_KEY_TIMEOUT`,
//!   `WhichKeyEntry`, `render_which_key_popup`, `render_which_key_for_leader`).
//! - [`toast`]: Bounded deduplicating toast queue (`ToastLevel`, `Toast`, `ToastQueue`,
//!   `DEFAULT_TOAST_TTL`) and leak-protected background task tracker (`STALE_TASK_AFTER`,
//!   `TaskState`, `TaskEntry`, `TaskBoard`).
//! - [`cache`]: Zero-dependency render caches (`DualHasher`, `FrameLruCache`, `SmallLru`,
//!   `SegmentedLineStream`, `SegmentedLineStreamBuilder`).
//! - [`modals`]: Reusable zero-`tokio` CJK-safe modals (`file_picker`, `palette`, `menu`,
//!   `path_input`, `list_modal`).
//! - [`ansi`]: Non-interactive ANSI SGR serializer (`write_lines_ansi`,
//!   `lines_to_ansi_string`, `print_lines_with_pager`) quantized by `TerminalColorTier`.
//! - [`icons`]: Standard Unicode and 7-bit ASCII icon sets (`IconSet`, `UNICODE_ICONS`,
//!   `ASCII_ICONS`) with `--no-nerd-fonts`, `BITEFOUNDRY_ASCII=1`, and `TERM=dumb` fallback.
//! - [`terminal`]: Nesting-safe DEC Mode 2026 synchronized update guard (`SyncGuard`),
//!   safe synchronized draw wrapper (`draw_synchronized`), DSR-timeout-resilient Ratatui
//!   backend adapter (`SafeCursorBackend`, `open_resilient_terminal`,
//!   `open_resilient_stdout`), panic-safe terminal teardown
//!   (`restore_terminal_best_effort`, `install_panic_hook`,
//!   `register_panic_cleanup`), RAII terminal session guard (`TerminalOptions`,
//!   `TerminalGuard` with `enter_with_options`/`restore`/`reenter`), external
//!   `$VISUAL`/`$EDITOR` handoff (`resolve_external_editor`,
//!   `resolve_external_editor_from`, `run_with_suspended_tui`,
//!   `edit_text_in_external_editor`), Windows ConPTY paste-burst coalescer
//!   (`PasteBurstDetector` with Repeat + AltGr support), zero-wakeup OS-blocking terminal
//!   event reader (`EventReader`, `refresh_cell_px_paused`), and synchronous event-loop
//!   pacing / batching helpers (`FramePacer`, `TermEventBacklog`, `event_invalidates_hitmap`,
//!   `next_loop_deadline`, `FRAME_MIN_INTERVAL`, `BATCH_TIME_CAP`, `BATCH_EVENT_CAP`,
//!   `coalesce_pushed_event`, `earliest_deadline`).
//!
//! # Quick Example
//!
//! ```rust
//! use bitefoundry_theme::{editorial_light, SemanticStyles, TerminalColorTier};
//! use bitefoundry_tui_chrome::{
//!     centered_modal_rect, clear_box_area, draw_rounded_frame, format_thousands,
//!     is_safe_terminal_area, lines_to_ansi_string, normalize_ime_char, render_confirm_modal,
//!     selection_offset, truncate_width, ConfirmFriction, ConfirmOutcome, ConfirmSpec,
//!     FrameHeader, FrameHint, FrameStyles, FrameTab, IconSet, ASCII_ICONS,
//! };
//! use bitefoundry_tui_mouse::HitMap;
//! use ratatui::buffer::Buffer;
//! use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
//! use ratatui::layout::Rect;
//! use ratatui::text::Line;
//!
//! assert_eq!(truncate_width("한글문서제목", 7), "한글문…");
//! assert_eq!(format_thousands(1234567), "1,234,567");
//! assert_eq!(selection_offset(12, 20, 5, 10), 10);
//! assert_eq!(normalize_ime_char('ㅂ'), 'q');
//! assert_eq!(IconSet::resolve_with_env(true, None, None), ASCII_ICONS);
//! assert_eq!(
//!     lines_to_ansi_string(&[Line::from("plain")], TerminalColorTier::NoColor),
//!     "plain\n"
//! );
//!
//! let spec = ConfirmSpec::destructive("Delete", "Remove item?")
//!     .with_blast_radius("Target", "#release");
//! assert_eq!(spec.friction, ConfirmFriction::DestructiveUppercaseY);
//! assert_eq!(
//!     spec.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
//!     ConfirmOutcome::Ignored
//! );
//! assert_eq!(
//!     spec.handle_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT)),
//!     ConfirmOutcome::Confirmed
//! );
//!
//! let area = Rect::new(0, 0, 80, 24);
//! assert!(is_safe_terminal_area(area));
//! let modal = centered_modal_rect(area, 50, 12);
//! let mut buf = Buffer::empty(area);
//! let semantic = SemanticStyles::new(editorial_light());
//! let styles = FrameStyles::from_semantic(&semantic);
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
//! let confirm_rect = render_confirm_modal(&mut buf, area, &spec, &semantic);
//! assert!(!confirm_rect.is_empty());
//! ```
//!
//! ## Toast queue
//!
//! ```rust
//! use bitefoundry_tui_chrome::{ToastLevel, ToastQueue};
//!
//! let mut toasts = ToastQueue::new();
//! toasts.info("Sync started");
//! toasts.info("Sync started"); // deduplicated
//! assert_eq!(toasts.len(), 1);
//! toasts.success("Saved");
//! assert_eq!(toasts.current().map(|t| (t.level, t.message.as_str())), Some((ToastLevel::Success, "Saved")));
//! ```

#![cfg_attr(not(test), deny(clippy::unwrap_used))]
#![cfg_attr(not(any(windows, unix)), forbid(unsafe_code))]

#[forbid(unsafe_code)]
pub mod ansi;
#[forbid(unsafe_code)]
pub mod cache;
#[forbid(unsafe_code)]
pub mod cell_diff;
#[forbid(unsafe_code)]
pub mod confirm;
#[forbid(unsafe_code)]
pub mod editor;
#[forbid(unsafe_code)]
pub mod frame;
#[forbid(unsafe_code)]
pub mod guard;
#[forbid(unsafe_code)]
pub mod icons;
#[forbid(unsafe_code)]
pub mod ime;
#[forbid(unsafe_code)]
pub mod modals;
#[forbid(unsafe_code)]
pub mod registry;
pub mod terminal;
#[forbid(unsafe_code)]
pub mod text;
#[forbid(unsafe_code)]
pub mod toast;

pub use ansi::{lines_to_ansi_string, print_lines_with_pager, write_lines_ansi};
pub use cache::{
    DualHasher, FrameLruCache, SegmentedLineStream, SegmentedLineStreamBuilder, SmallLru,
};
pub use cell_diff::{fit_cols_with, write_chrome};
pub use confirm::{
    render_confirm_modal, render_confirm_modal_with_layout, ConfirmFriction, ConfirmModalLayout,
    ConfirmOutcome, ConfirmSpec,
};
pub use editor::Editor;
pub use frame::{
    apply_backdrop_scrim, draw_borderless_top_bar, draw_elevated_card, draw_pane_header,
    draw_rounded_frame, draw_surface_chip, draw_surface_frame, draw_surface_pill, fill_surface,
    paint_accent_row, paint_horizontal_divider, paint_vertical_divider, pill_display_width,
    render_responsive_keycap_hints, render_responsive_keycap_hints_clickable,
    render_responsive_keycap_hints_with_ascii, render_section_header, FrameHeader, FrameHint,
    FrameStyles, FrameTab, ASCII_BORDER_SET,
};
pub use guard::{
    centered_modal_rect, clear_box_area, is_safe_terminal_area, mark_always_update_rects,
};
pub use icons::{IconSet, ASCII_ICONS, UNICODE_ICONS};
pub use ime::{
    edit_line, is_actionable_key, normalize_ime_char, normalize_ime_key, printable_text_char,
    ComposeResult, HangulComposer,
};
pub use modals::{
    anchored_popup_rect, expand_path_against, expand_path_with_home, fuzzy_matches,
    parse_zoxide_output, render_context_menu, render_file_picker_modal, render_list_modal,
    render_palette_modal, render_path_input_modal, ContextMenuItem, ContextMenuOutcome,
    ContextMenuState, FilePickerEntry, FilePickerMode, FilePickerOutcome, FilePickerState,
    ListModalItem, ListModalOutcome, ListModalState, PaletteEntry, PaletteOutcome, PaletteState,
    PathInputOutcome, PathInputState,
};
pub use registry::{
    render_help_modal, render_which_key_for_leader, render_which_key_popup, ActionDescriptor,
    ActionRegistry, HelpModalConfig, LeaderState, WhichKeyEntry, WHICH_KEY_TIMEOUT,
};
pub use terminal::{
    coalesce_pushed_event, draw_synchronized, earliest_deadline, edit_text_in_external_editor,
    event_invalidates_hitmap, install_panic_hook, next_loop_deadline, open_resilient_stdout,
    open_resilient_terminal, refresh_cell_px_paused, register_panic_cleanup,
    resolve_external_editor, resolve_external_editor_from, restore_terminal_best_effort,
    run_with_suspended_tui, EventReader, FramePacer, PasteBurstDetector, SafeCursorBackend,
    SyncGuard, TermEventBacklog, TerminalGuard, TerminalOptions, BATCH_EVENT_CAP, BATCH_TIME_CAP,
    FRAME_MIN_INTERVAL,
};
pub use text::{
    format_thousands, middle_truncate, selection_offset, truncate_width, truncate_width_ascii,
    wrap_plain_text,
};
pub use toast::{
    TaskBoard, TaskEntry, TaskState, Toast, ToastLevel, ToastQueue, DEFAULT_TOAST_TTL,
    STALE_TASK_AFTER,
};
