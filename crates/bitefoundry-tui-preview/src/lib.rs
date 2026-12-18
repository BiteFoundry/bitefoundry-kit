//! Shared zero-`tokio` HTML/Markdown and inline terminal image preview modals for
//! BiteFoundry TUI applications.
//!
//! Combines [`bitefoundry_tui_chrome`], [`bitefoundry_media`], [`bitefoundry_html`],
//! [`bitefoundry_theme`], [`bitefoundry_tui_mouse`], and [`ratatui`] into a lean UI
//! bridge that eliminates duplicated `html_preview.rs` and `image_preview.rs` overlays
//! across BiteFoundry TUI apps.
//!
//! # Modules
//!
//! - [`html_preview`]: Interactive HTML/Markdown preview modal (`HtmlPreviewState`,
//!   `HtmlPreviewMode`, `HtmlPreviewOutcome`, `HtmlPreviewLayout`, `CachedHtmlGraphic`,
//!   `HtmlThemeExt`, `html_theme_from_semantic`, `HtmlRenderContext`,
//!   `render_html_preview_modal`, `draw_html_preview_modal`).
//! - [`image_preview`]: Full-screen inline terminal image preview modal
//!   (`ImagePreviewState`, `ImagePreviewOutcome`, `ImagePreviewLayout`,
//!   `ImageViewportGeometry`, `compute_image_viewport`, `crop_cache_key`,
//!   `ImageRenderContext`, `render_image_preview_modal`, `draw_image_preview_modal`).
//! - [`pixel`]: Shared pixel-layer placement output (`PixelLayerPlacement`) and
//!   Ratatui [`CellDiffOption::Skip`](ratatui::buffer::CellDiffOption::Skip) buffer
//!   masking (`mask_pixel_cells`, `rect_contains`).
//!
//! # Quick Example
//!
//! ```rust
//! use bitefoundry_theme::{midnight_dark, SemanticStyles};
//! use bitefoundry_tui_preview::{
//!     render_html_preview_modal, render_image_preview_modal, HtmlPreviewMode,
//!     HtmlPreviewOutcome, HtmlPreviewState, HtmlRenderContext, HtmlTheme, HtmlThemeExt,
//!     ImagePreviewOutcome, ImagePreviewState, ImageRenderContext,
//! };
//! use ratatui::buffer::Buffer;
//! use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
//! use ratatui::layout::Rect;
//!
//! let semantic = SemanticStyles::new(midnight_dark());
//! let html_theme = HtmlTheme::from_semantic(&semantic);
//! assert_eq!(html_theme.accent, semantic.accent);
//!
//! let area = Rect::new(0, 0, 80, 24);
//! let mut buf = Buffer::empty(area);
//! let mut pixels = Vec::new();
//!
//! let mut html_state = HtmlPreviewState::new(
//!     Some("Report".to_string()),
//!     "<h1>Quarterly Update</h1><p>All green.</p>".to_string(),
//! );
//! let html_layout = render_html_preview_modal(
//!     &mut buf,
//!     area,
//!     &mut html_state,
//!     &HtmlRenderContext::new(&semantic),
//!     &mut pixels,
//! );
//! assert!(!html_layout.is_empty());
//! assert_eq!(
//!     html_state.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE)),
//!     HtmlPreviewOutcome::ToggleMode
//! );
//! assert_eq!(html_state.mode(), HtmlPreviewMode::Raw);
//!
//! let mut img_state = ImagePreviewState::new("diagram.png", 0, 3);
//! let img_layout = render_image_preview_modal(
//!     &mut buf,
//!     area,
//!     &mut img_state,
//!     &ImageRenderContext::new(&semantic, "doc:att1", None),
//!     &mut pixels,
//! );
//! assert!(!img_layout.is_empty());
//! assert_eq!(
//!     img_state.handle_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE)),
//!     ImagePreviewOutcome::ZoomChanged
//! );
//! assert_eq!(img_state.zoom_pct, 125);
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod html_preview;
mod html_preview_render;
pub mod image_preview;
mod image_preview_render;
pub mod pixel;

pub use bitefoundry_html;
pub use bitefoundry_html::{ContentKind, HtmlEffect, HtmlTheme, HtmlViewSession, SourceKind};
pub use bitefoundry_media;
pub use bitefoundry_media::{
    ActivePixelGraphic, FitBox, PixelPlacement, RenderedTerminalImage, TerminalGraphicsCaps,
    TerminalImageProtocol,
};

pub use html_preview::{
    draw_html_preview_modal, html_theme_from_semantic, html_theme_from_tokens,
    render_html_preview_modal, CachedHtmlGraphic, HtmlPreviewLayout, HtmlPreviewMode,
    HtmlPreviewOutcome, HtmlPreviewState, HtmlRenderContext, HtmlThemeExt,
};
pub use image_preview::{
    clamp_zoom_pct, compute_image_viewport, crop_cache_key, draw_image_preview_modal,
    draw_image_preview_modal_with_options, render_image_preview_modal,
    render_image_preview_modal_with_options, ImagePreviewLayout, ImagePreviewOutcome,
    ImagePreviewState, ImageRenderContext, ImageRenderOptions, ImageViewportGeometry,
    DEFAULT_ZOOM_PCT, MAX_ZOOM_PCT, MIN_ZOOM_PCT, ZOOM_STEP_PCT,
};
pub use pixel::{mask_pixel_cells, rect_contains, PixelLayerPlacement};
