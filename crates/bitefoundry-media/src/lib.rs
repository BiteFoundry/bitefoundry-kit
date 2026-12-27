#![cfg_attr(not(test), deny(clippy::unwrap_used))]

//! Shared terminal image preview engine (Kitty, iTerm2, Sixel, Truecolor Unicode Half-Blocks,
//! ConPTY/POSIX capability probing, content sniffing, bounded image caching, and TUI pixel-layer
//! reconciliation) for BiteFoundry TUI apps.
//!
//! ```
//! use bitefoundry_media::{
//!     parse_pixel_key, FitBox, ImageProtocolPreference, ParsedPixelKey, TerminalImageProtocol,
//! };
//!
//! let fit = FitBox::fixed(80, 24);
//! assert!(!fit.scrollable);
//! assert_eq!(ImageProtocolPreference::parse_str("iterm"), Some(ImageProtocolPreference::Iterm2));
//! assert!(TerminalImageProtocol::Sixel.is_pixel());
//! assert_eq!(
//!     parse_pixel_key("img:1#crop:0,4,80,20"),
//!     ParsedPixelKey { base_key: "img:1", crop: Some((0, 4, 80, 20)) }
//! );
//! ```

pub mod cache;
pub mod contact_sheet;
pub mod halfblock;
pub mod kitty;
pub mod pixel_layer;
pub mod probe;
pub mod protocol;
pub mod render;
pub mod sixel;
pub mod sniff;
pub mod typography;
pub mod win_console;

pub use cache::DecodedImageCache;
pub use contact_sheet::{
    encode_banded_png_rgba, encode_contact_sheet_rgba, encode_contact_sheet_streaming,
    ContactSheetLayout, ContactSheetOptions, GridCols, DEFAULT_BAND_BUDGET_BYTES,
};
pub use halfblock::{
    compute_halfblock_dims, compute_pixel_fit_for_protocol, halfblock_lines_to_ansi,
    render_halfblocks_rgba,
};
pub use kitty::{
    choose_kitty_fit_axis, emit_kitty_dirty_bands, emit_kitty_dirty_bands_with_options,
    encode_iterm2_rgba, encode_kitty_band_rgba, encode_png_rgba_fast, kitty_delete_all_sequence,
    kitty_delete_preview_sequence, KittyImageIds, KITTY_BAND_ID_BASE, KITTY_BAND_ROWS,
};
pub use pixel_layer::{
    cached_pixel_payload_len, clamp_pixel_rect, clamp_pixel_rect_above_status,
    cleanup_kitty_graphics_with_passthrough, delete_kitty_image_with_passthrough,
    emit_pixel_payloads, erase_pixel_plan, flush_and_reset_always_update,
    flush_kitty_cleanup_if_used, format_pixel_crop_key, kitty_cleanup_sequence,
    mark_always_update_rects, mark_global_kitty_used, parse_pixel_key, reconcile_and_emit_pixels,
    reconcile_and_emit_pixels_with_options, reset_global_kitty_used, resolve_cached_pixel_payload,
    rewrite_kitty_image_id, was_global_kitty_used, ParsedPixelKey, PixelLayerTracker,
    PixelPlacement, PixelReconcileOutcome, PixelReconcilePlan, KITTY_CLEANUP_SEQUENCE,
};
pub use probe::{
    detect_graphics_caps, detect_graphics_caps_auto, detect_stdout_protocol,
    effective_cli_protocol_preference, is_stackbite_env, is_stackbite_env_with,
    parse_csi_cell_size_reply, parse_csi_win_size_reply, parse_da1_has_sixel, parse_kitty_query_ok,
    probe_terminal_graphics_caps, probe_terminal_graphics_caps_cli_with_passthrough,
    probe_terminal_graphics_caps_with_passthrough, refresh_cell_pixel_size,
    refresh_cell_pixel_size_with_passthrough, resolve_protocol_from_env_map,
};
pub use protocol::{
    cell_px_from_window_px, color_to_rgb, compute_rounded_cell_px, compute_sixel_safe_pixel_height,
    erase_pixel_rect_sequence, preview_cache_key, preview_image_cache_key,
    preview_image_cache_key_for_fit, write_tmux_passthrough, ActivePixelGraphic, CanvasBandGeom,
    FitBox, ImageProtocolPreference, KittyFitAxis, TerminalGraphicsCaps, TerminalGraphicsProtocol,
    TerminalImageProtocol, DEFAULT_FALLBACK_CELL_PX, DEFAULT_MAX_IMAGE_CACHE_ENTRIES,
    DEFAULT_PREVIEW_BG_RGB, ENV_CELL_PX_KEYS, ENV_PROTOCOL_KEYS, KITTY_PREVIEW_IMAGE_ID,
    MAX_IMAGE_CACHE_BYTES, MAX_QUANT_LOOKUP_CACHE, MAX_RENDER_PX_H, MAX_RENDER_PX_W,
    MAX_SIXEL_PIXELS,
};
pub use render::{
    decode_and_render_for_protocol, decode_and_render_halfblocks,
    decode_and_render_halfblocks_with_cell_px, render_ansi_stdout, render_ansi_stdout_with_caps,
    render_ansi_stdout_with_pref, render_for_stdout, render_for_stdout_with_protocol,
    render_halfblocks, render_halfblocks_with_bg, render_kitty_png_fitted, RenderedTerminalImage,
};
pub use sixel::{
    compute_dirty_sixel_strip, compute_dirty_sixel_strips, emit_sixel_strip,
    emit_sixel_strip_with_passthrough, emit_sixel_strip_with_scratch, encode_sixel_rgba,
    redmean_dist_sq, sixel_band_rows, SixelScratch, SixelStrip,
};
pub use sniff::{
    decode_data_image_uri, fonts_ready, is_image_attachment, is_image_mime_or_name,
    is_safe_raster_image, looks_like_html_bytes, looks_like_svg_bytes, prewarm_fonts,
    validate_raster_image_bytes, warm_fonts_blocking,
};
pub use typography::{
    build_typo_svg, contains_cjk, has_unsupported_typo_chars, render_typo_slot,
    resolve_installed_font_name, typo_slot_cache_key, FontRole, TypoSlot, TypographyPreference,
    MAX_TYPO_INPUT_CHARS, MIN_TYPO_SLOT_PX_H, MIN_TYPO_SLOT_ROWS,
};
pub use win_console::{
    register_event_consumer, restore_windows_console_mode_flags, take_buffered_events,
    WIN_ENABLE_EXTENDED_FLAGS, WIN_ENABLE_QUICK_EDIT_MODE, WIN_ENABLE_VIRTUAL_TERMINAL_INPUT,
};
