//! Cell-aligned HiDPI drawing, terminal image composition and interactive widgets.
//!
//! Paint base surfaces after layout. For overlay-only frames, reset the overlays
//! and repaint them in order before emitting the visible pixels.
//!
//! ```
//! use bitefoundry_media::{PixelLayerTracker, TerminalImageProtocol, KITTY_BAND_ID_BASE};
//! use bitefoundry_pixel_ui::{PixelCompositor, RegionSpec, StudioPalette};
//! use ratatui::layout::Rect;
//!
//! # fn main() -> anyhow::Result<()> {
//! let mut pixels = PixelCompositor::<1>::default();
//! let palette = StudioPalette::LIGHT;
//! let canvas = RegionSpec {
//!     rect: Rect::new(0, 0, 20, 4),
//!     background: palette.paper_bg,
//!     kitty_base: KITTY_BAND_ID_BASE,
//! };
//! anyhow::ensure!(pixels.layout([canvas], (10, 20)), "canvas too large");
//! pixels.region_mut(0).surface().fill_circle(20., 20., 8., palette.accent);
//! let mut output = Vec::new();
//! let mut tracker = PixelLayerTracker::new();
//! pixels.emit(&mut output, TerminalImageProtocol::Kitty, &mut tracker, &[])?;
//! assert_eq!(pixels.placed_bands(0), 1);
//! # Ok(())
//! # }
//! ```
#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod compositor;
pub mod surface;
pub mod widgets;

pub use compositor::{
    outside_popup, PixelCompositor, PixelRegion, RegionSpec, KITTY_OVERLAY_ID_BASE,
    MAX_SURFACE_RGBA_BYTES,
};
pub use surface::{
    blend_glyph_mask, cell_pixels, linear_gradient, radial_gradient, rgba_to_premultiplied_pixmap,
    snapped_glyph, ui_font_px, DrawCtx, PixelHitCollector, PixelOverlayRect, PixelSurface, PxRect,
    Rgba, StudioPalette, TextShapeCache, UiFontRole,
};
pub use widgets::{
    paint_theme_picker_card_pixel, paint_theme_picker_pixel, shadow_pad_rect,
    theme_picker_card_rect, ContextMenu, ContextMenuPaintResult, OverlayScrollbarHits,
    OverlayScrollbars, ScrollbarAxisState, ScrollbarHits, ThemePickerLabels, Toast,
    THEME_PICKER_SCRIM,
};
