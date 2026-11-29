//! Shared terminal image preview engine (Kitty, iTerm2, Sixel, Truecolor Unicode Half-Blocks,
//! ConPTY/POSIX capability probing, content sniffing, and bounded image caching) for BiteFoundry TUI apps.
//!
//! ```
//! use bitefoundry_media::{FitBox, ImageProtocolPreference, TerminalImageProtocol};
//!
//! let fit = FitBox::fixed(80, 24);
//! assert!(!fit.scrollable);
//! assert_eq!(ImageProtocolPreference::parse_str("iterm"), Some(ImageProtocolPreference::Iterm2));
//! assert!(TerminalImageProtocol::Sixel.is_pixel());
//! ```

pub mod cache;
pub mod halfblock;
pub mod kitty;
pub mod probe;
pub mod protocol;
pub mod render;
pub mod sixel;
pub mod sniff;
pub mod win_console;

pub use cache::DecodedImageCache;
pub use halfblock::{compute_halfblock_dims, compute_pixel_fit_for_protocol};
pub use kitty::{choose_kitty_fit_axis, kitty_delete_all_sequence, kitty_delete_preview_sequence};
pub use probe::{
    detect_graphics_caps, detect_graphics_caps_auto, detect_stdout_protocol, is_stackbite_env,
    is_stackbite_env_with, parse_csi_cell_size_reply, parse_csi_win_size_reply,
    parse_da1_has_sixel, parse_kitty_query_ok, probe_terminal_graphics_caps,
    refresh_cell_pixel_size, resolve_protocol_from_env_map,
};
pub use protocol::{
    cell_px_from_window_px, color_to_rgb, compute_rounded_cell_px, compute_sixel_safe_pixel_height,
    erase_pixel_rect_sequence, preview_cache_key, preview_image_cache_key,
    preview_image_cache_key_for_fit, ActivePixelGraphic, FitBox, ImageProtocolPreference,
    KittyFitAxis, TerminalGraphicsCaps, TerminalGraphicsProtocol, TerminalImageProtocol,
    DEFAULT_FALLBACK_CELL_PX, DEFAULT_MAX_IMAGE_CACHE_ENTRIES, DEFAULT_PREVIEW_BG_RGB,
    ENV_CELL_PX_KEYS, ENV_PROTOCOL_KEYS, KITTY_PREVIEW_IMAGE_ID, MAX_IMAGE_CACHE_BYTES,
    MAX_QUANT_LOOKUP_CACHE, MAX_RENDER_PX_H, MAX_RENDER_PX_W, MAX_SIXEL_PIXELS,
};
pub use render::{
    decode_and_render_for_protocol, decode_and_render_halfblocks,
    decode_and_render_halfblocks_with_cell_px, render_ansi_stdout, render_ansi_stdout_with_caps,
    render_ansi_stdout_with_pref, render_for_stdout, render_for_stdout_with_protocol,
    render_halfblocks, render_halfblocks_with_bg, RenderedTerminalImage,
};
pub use sixel::{encode_sixel_rgba, redmean_dist_sq};
pub use sniff::{
    decode_data_image_uri, is_image_attachment, is_image_mime_or_name, is_safe_raster_image,
    looks_like_html_bytes, looks_like_svg_bytes, validate_raster_image_bytes,
};
pub use win_console::{
    restore_windows_console_mode_flags, WIN_ENABLE_EXTENDED_FLAGS, WIN_ENABLE_QUICK_EDIT_MODE,
    WIN_ENABLE_VIRTUAL_TERMINAL_INPUT,
};
