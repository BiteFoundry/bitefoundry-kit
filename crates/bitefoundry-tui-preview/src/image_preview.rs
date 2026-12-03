//! Full-screen inline terminal image preview modal state, zoom/pan geometry,
//! `#crop:` key generation, and keyboard/mouse input handlers.

use bitefoundry_media::{format_pixel_crop_key, FitBox, TerminalImageProtocol};
use bitefoundry_tui_chrome::{centered_modal_rect, is_actionable_key, normalize_ime_key};
use bitefoundry_tui_mouse::{ScrollbarDrag, ScrollbarGeom};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;

use crate::pixel::rect_contains;

pub use crate::image_preview_render::{
    draw_image_preview_modal, render_image_preview_modal, ImageRenderContext,
};

/// Minimum allowed zoom percentage (`25%`).
pub const MIN_ZOOM_PCT: u16 = 25;
/// Maximum allowed zoom percentage (`300%`).
pub const MAX_ZOOM_PCT: u16 = 300;
/// Default fit zoom percentage (`100%`).
pub const DEFAULT_ZOOM_PCT: u16 = 100;
/// Zoom increment/decrement step (`25%`).
pub const ZOOM_STEP_PCT: u16 = 25;

/// Clamps `zoom_pct` to the supported `25..=300` range.
#[must_use]
pub const fn clamp_zoom_pct(zoom_pct: u16) -> u16 {
    if zoom_pct < MIN_ZOOM_PCT {
        MIN_ZOOM_PCT
    } else if zoom_pct > MAX_ZOOM_PCT {
        MAX_ZOOM_PCT
    } else {
        zoom_pct
    }
}

/// Outcome returned by [`ImagePreviewState`] key, mouse, scroll, and scrollbar handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImagePreviewOutcome {
    /// Event handled; keep the modal open with no reload or external action required.
    Continue,
    /// Dismiss the modal (`Esc`, `q`, `v`, `Ctrl+C`, or clicking `[✕ Esc]`).
    Close,
    /// Moved to the previous image in the gallery (`[`, `←`, or clicking `[←]`).
    PrevImage,
    /// Moved to the next image in the gallery (`]`, `→`, or clicking `[→]`).
    NextImage,
    /// Zoom percentage changed (`+`, `=`, `-`, `0`, or clicking `[-]` / `[+]` / `[Fit]`).
    ZoomChanged,
    /// Graphics protocol cycled (`p` or clicking `[Protocol]`).
    ProtocolChanged,
    /// Open the current image externally (`o`).
    OpenExternal,
    /// Save/download the current image (`d` / `s`).
    SaveAs,
}

/// Rendered hit-test geometry for an image preview modal, its toolbar pills, and scrollbars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImagePreviewLayout {
    /// Outer modal border rectangle.
    pub modal: Rect,
    /// Inner image viewport rectangle (excluding footer toolbar).
    pub viewport: Rect,
    /// Centered cell rectangle occupied by the rendered image slice.
    pub image_rect: Rect,
    /// Clickable `[←]` previous-image toolbar button.
    pub prev_button: Rect,
    /// Clickable `[→]` next-image toolbar button.
    pub next_button: Rect,
    /// Clickable `[-]` zoom-out toolbar button.
    pub zoom_out_button: Rect,
    /// Clickable `[+]` zoom-in toolbar button.
    pub zoom_in_button: Rect,
    /// Clickable `[Fit]` reset-zoom toolbar button.
    pub fit_button: Rect,
    /// Clickable `[Protocol]` cycle-protocol toolbar button.
    pub protocol_button: Rect,
    /// Clickable `[✕ Esc]` close pill on the top-right border.
    pub close_button: Rect,
    /// Vertical scrollbar track rectangle (or [`Rect::ZERO`] when not vertically scrollable).
    pub v_scrollbar: Rect,
    /// Horizontal scrollbar track rectangle (or [`Rect::ZERO`] when not horizontally scrollable).
    pub h_scrollbar: Rect,
    /// Vertical scrollbar geometry for click/thumb drag calculations.
    pub v_scrollbar_geom: Option<ScrollbarGeom>,
    /// Maximum valid horizontal pan offset (`pan_x`).
    pub max_pan_x: u16,
    /// Maximum valid vertical pan offset (`pan_y`).
    pub max_pan_y: u16,
}

impl ImagePreviewLayout {
    /// Returns `true` when the modal did not fit in the available terminal area.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.modal.width == 0 || self.modal.height == 0
    }
}

/// Computed image viewport geometry, clamped pan offsets, centered draw rect, and scrollbar flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageViewportGeometry {
    pub avail_w: u16,
    pub avail_h: u16,
    pub max_pan_x: u16,
    pub max_pan_y: u16,
    pub pan_x: u16,
    pub pan_y: u16,
    pub target_rect: Rect,
    pub show_v_scrollbar: bool,
    pub show_h_scrollbar: bool,
}

/// Computes viewport crop/pan bounds, scrollbar reservation, and centered image placement rect.
#[must_use]
pub fn compute_image_viewport(
    img_area: Rect,
    total_cols: u16,
    total_rows: u16,
    pan_x: u16,
    pan_y: u16,
    reserve_sixel_safety_row: bool,
) -> ImageViewportGeometry {
    let base_h = if reserve_sixel_safety_row {
        img_area.height.saturating_sub(1).max(1)
    } else {
        img_area.height
    };
    let mut show_v = total_rows > base_h && img_area.width > 2;
    let mut avail_w = if show_v {
        img_area.width.saturating_sub(1)
    } else {
        img_area.width
    };
    let show_h = total_cols > avail_w && base_h > 2;
    let avail_h = if show_h {
        base_h.saturating_sub(1)
    } else {
        base_h
    };
    if !show_v && total_rows > avail_h && img_area.width > 2 {
        show_v = true;
        avail_w = img_area.width.saturating_sub(1);
    }

    let max_pan_x = total_cols.saturating_sub(avail_w);
    let max_pan_y = total_rows.saturating_sub(avail_h);
    let clamped_x = pan_x.min(max_pan_x);
    let clamped_y = pan_y.min(max_pan_y);

    let draw_w = total_cols.saturating_sub(clamped_x).min(avail_w);
    let draw_h = total_rows.saturating_sub(clamped_y).min(avail_h);
    let x_pad = avail_w.saturating_sub(draw_w) / 2;
    let y_pad = avail_h.saturating_sub(draw_h) / 2;
    let target_rect = Rect::new(
        img_area.x.saturating_add(x_pad),
        img_area.y.saturating_add(y_pad),
        draw_w,
        draw_h,
    );

    ImageViewportGeometry {
        avail_w,
        avail_h,
        max_pan_x,
        max_pan_y,
        pan_x: clamped_x,
        pan_y: clamped_y,
        target_rect,
        show_v_scrollbar: show_v,
        show_h_scrollbar: show_h,
    }
}

/// Generates a pixel-layer cache key for an image frame, appending `#crop:pan_x,pan_y,avail_w,avail_h`
/// via [`bitefoundry_media::format_pixel_crop_key`] whenever the image is panned or overflows the viewport.
#[must_use]
pub fn crop_cache_key(
    base_key: &str,
    pan_x: u16,
    pan_y: u16,
    avail_w: u16,
    avail_h: u16,
    total_cols: u16,
    total_rows: u16,
) -> String {
    if pan_x > 0 || pan_y > 0 || total_cols > avail_w || total_rows > avail_h {
        format_pixel_crop_key(base_key, pan_x, pan_y, avail_w, avail_h)
    } else {
        base_key.to_string()
    }
}

/// Stateful inline terminal image preview modal (gallery navigation, zoom, pan, protocol badge,
/// loading/error banners, and mouse hit-testing).
#[derive(Debug, Clone)]
pub struct ImagePreviewState {
    /// Zero-based index of the active image in the gallery.
    pub index: usize,
    /// Total number of images in the gallery.
    pub count: usize,
    /// Display title or filename of the active image.
    pub title: String,
    /// Zoom percentage clamped to `25..=300` (default `100`).
    pub zoom_pct: u16,
    /// `true` when displaying in fit-to-viewport mode (`100%` without manual zoom override).
    pub fit_mode: bool,
    /// Horizontal pan offset in terminal cells.
    pub pan_x: u16,
    /// Vertical pan offset in terminal cells.
    pub pan_y: u16,
    /// Active graphics protocol shown in the title badge and cycled via `p` / `[Protocol]`.
    pub protocol: TerminalImageProtocol,
    /// Whether `prev_image()` / `next_image()` wrap around gallery ends (default `true`).
    pub wrap_gallery: bool,
    /// Show the open shortcut in the footer (default `true`).
    pub show_open_hint: bool,
    /// Show the save shortcut in the footer (default `true`).
    pub show_save_hint: bool,
    /// Whether the current image is currently loading/decoding.
    pub loading: bool,
    /// Optional load/decode error message displayed in the viewport.
    pub error: Option<String>,
    /// Layout captured from the most recent render pass.
    pub last_layout: ImagePreviewLayout,
    /// Vertical scrollbar drag state.
    pub scrollbar_drag: ScrollbarDrag<u8>,
}

impl ImagePreviewState {
    /// Creates a new [`ImagePreviewState`] for `title` at `index` of `count` gallery items.
    #[must_use]
    pub fn new(title: impl Into<String>, index: usize, count: usize) -> Self {
        let clamped_index = if count == 0 {
            0
        } else {
            index.min(count.saturating_sub(1))
        };
        Self {
            index: clamped_index,
            count,
            title: title.into(),
            zoom_pct: DEFAULT_ZOOM_PCT,
            fit_mode: true,
            pan_x: 0,
            pan_y: 0,
            protocol: TerminalImageProtocol::Halfblock,
            wrap_gallery: true,
            show_open_hint: true,
            show_save_hint: true,
            loading: false,
            error: None,
            last_layout: ImagePreviewLayout::default(),
            scrollbar_drag: ScrollbarDrag::new(),
        }
    }

    /// Sets the initial [`TerminalImageProtocol`] label shown in the modal title.
    #[must_use]
    pub const fn with_protocol(mut self, protocol: TerminalImageProtocol) -> Self {
        self.protocol = protocol;
        self
    }

    /// Configures gallery navigation wrap-around (`true` = wrap, `false` = clamp at bounds).
    #[must_use]
    pub const fn with_wrap_gallery(mut self, wrap_gallery: bool) -> Self {
        self.wrap_gallery = wrap_gallery;
        self
    }

    /// Updates the active gallery item metadata and clears transient pan/error state.
    pub fn set_current(&mut self, index: usize, count: usize, title: impl Into<String>) {
        self.count = count;
        self.index = if count == 0 {
            0
        } else {
            index.min(count.saturating_sub(1))
        };
        self.title = title.into();
        self.pan_x = 0;
        self.pan_y = 0;
        self.error = None;
    }

    /// Marks the active image as loading (`true`) or settled (`false`).
    pub fn set_loading(&mut self, loading: bool) {
        self.loading = loading;
        if loading {
            self.error = None;
        }
    }

    /// Sets or clears the load/decode error message.
    pub fn set_error(&mut self, error: Option<String>) {
        self.error = error;
        if self.error.is_some() {
            self.loading = false;
        }
    }

    /// Computes the centered modal bounding rectangle for terminal `area`.
    #[must_use]
    pub fn modal_rect(area: Rect) -> Rect {
        let w = area.width.saturating_sub(4).max(20).min(area.width);
        let h = area.height.saturating_sub(2).max(10).min(area.height);
        centered_modal_rect(area, w, h)
    }

    /// Computes the inner `(view_cols, view_rows)` image viewport dimensions for terminal `area`.
    #[must_use]
    pub fn viewport_dimensions(area: Rect) -> (u16, u16) {
        let safe_area = Rect::new(0, 0, area.width.max(24), area.height.max(12));
        let rect = Self::modal_rect(safe_area);
        let view_cols = rect.width.saturating_sub(2).max(12);
        let view_rows = rect.height.saturating_sub(3).max(6);
        (view_cols, view_rows)
    }

    /// Returns a scrollable [`FitBox`] sized for terminal `area` at `self.zoom_pct`.
    #[must_use]
    pub fn fit_box(&self, area: Rect) -> FitBox {
        let (view_cols, view_rows) = Self::viewport_dimensions(area);
        FitBox::scrollable(view_cols, view_rows, self.zoom_pct)
    }

    /// Increases zoom by `25%` up to `300%`, returning `true` if `zoom_pct` changed.
    pub fn zoom_in(&mut self) -> bool {
        let next = clamp_zoom_pct(self.zoom_pct.saturating_add(ZOOM_STEP_PCT));
        let changed = next != self.zoom_pct || self.fit_mode;
        self.zoom_pct = next;
        self.fit_mode = false;
        changed
    }

    /// Decreases zoom by `25%` down to `25%` and resets pan offsets, returning `true` if changed.
    pub fn zoom_out(&mut self) -> bool {
        let next = clamp_zoom_pct(self.zoom_pct.saturating_sub(ZOOM_STEP_PCT));
        let changed = next != self.zoom_pct || self.fit_mode;
        self.zoom_pct = next;
        self.fit_mode = false;
        self.pan_x = 0;
        self.pan_y = 0;
        changed
    }

    /// Sets zoom explicitly (clamped to `25..=300`), returning `true` if changed.
    pub fn set_zoom_pct(&mut self, pct: u16) -> bool {
        let next = clamp_zoom_pct(pct);
        let changed = next != self.zoom_pct;
        self.zoom_pct = next;
        self.fit_mode = next == DEFAULT_ZOOM_PCT;
        if changed {
            self.pan_x = 0;
            self.pan_y = 0;
        }
        changed
    }

    /// Resets zoom to `100%`, enables fit mode, and resets pan offsets to `(0, 0)`.
    pub fn reset_fit(&mut self) {
        self.zoom_pct = DEFAULT_ZOOM_PCT;
        self.fit_mode = true;
        self.pan_x = 0;
        self.pan_y = 0;
    }

    /// Advances to the next gallery image, wrapping or clamping based on `wrap_gallery`.
    /// Returns `true` when the active gallery index changed.
    pub fn next_image(&mut self) -> bool {
        if self.count <= 1 {
            return false;
        }
        let next = if self.wrap_gallery {
            (self.index + 1) % self.count
        } else {
            (self.index + 1).min(self.count - 1)
        };
        if next == self.index {
            return false;
        }
        self.index = next;
        self.pan_x = 0;
        self.pan_y = 0;
        self.error = None;
        true
    }

    /// Moves to the previous gallery image, wrapping or clamping based on `wrap_gallery`.
    /// Returns `true` when the active gallery index changed.
    pub fn prev_image(&mut self) -> bool {
        if self.count <= 1 {
            return false;
        }
        let prev = if self.wrap_gallery {
            (self.index + self.count - 1) % self.count
        } else {
            self.index.saturating_sub(1)
        };
        if prev == self.index {
            return false;
        }
        self.index = prev;
        self.pan_x = 0;
        self.pan_y = 0;
        self.error = None;
        true
    }

    /// Cycles [`Self::protocol`] through Kitty -> iTerm2 -> Sixel -> Halfblock -> Kitty.
    pub fn cycle_protocol(&mut self) -> TerminalImageProtocol {
        self.protocol = self.protocol.next_manual();
        self.protocol
    }

    /// Clamps `(pan_x, pan_y)` in place against `(max_pan_x, max_pan_y)`.
    pub fn clamp_pan(&mut self, max_pan_x: u16, max_pan_y: u16) {
        self.pan_x = self.pan_x.min(max_pan_x);
        self.pan_y = self.pan_y.min(max_pan_y);
    }

    /// Handles a terminal [`KeyEvent`] with Korean 2-beolsik IME normalization.
    pub fn handle_key(&mut self, key: KeyEvent) -> ImagePreviewOutcome {
        if !is_actionable_key(key) {
            return ImagePreviewOutcome::Continue;
        }
        let key = normalize_ime_key(key);
        let has_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if has_ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) {
            return ImagePreviewOutcome::Close;
        }
        if has_ctrl {
            return ImagePreviewOutcome::Continue;
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'v') => ImagePreviewOutcome::Close,
            KeyCode::Up | KeyCode::Char('k') => self.handle_scroll(-2),
            KeyCode::Down | KeyCode::Char('j') => self.handle_scroll(2),
            KeyCode::PageUp => self.handle_scroll(-10),
            KeyCode::PageDown => self.handle_scroll(10),
            KeyCode::Home | KeyCode::Char('g') => {
                self.pan_x = 0;
                self.pan_y = 0;
                ImagePreviewOutcome::Continue
            }
            KeyCode::End | KeyCode::Char('G') => {
                self.pan_y = if self.last_layout.is_empty() {
                    u16::MAX
                } else {
                    self.last_layout.max_pan_y
                };
                ImagePreviewOutcome::Continue
            }
            KeyCode::Char('h') => self.handle_horizontal_scroll(-4),
            KeyCode::Char('l') => self.handle_horizontal_scroll(4),
            KeyCode::Left | KeyCode::Char('[') => {
                if self.prev_image() {
                    ImagePreviewOutcome::PrevImage
                } else {
                    ImagePreviewOutcome::Continue
                }
            }
            KeyCode::Right | KeyCode::Char(']') => {
                if self.next_image() {
                    ImagePreviewOutcome::NextImage
                } else {
                    ImagePreviewOutcome::Continue
                }
            }
            KeyCode::Char('+' | '=') => {
                self.zoom_in();
                ImagePreviewOutcome::ZoomChanged
            }
            KeyCode::Char('-') => {
                self.zoom_out();
                ImagePreviewOutcome::ZoomChanged
            }
            KeyCode::Char('0') => {
                self.reset_fit();
                ImagePreviewOutcome::ZoomChanged
            }
            KeyCode::Char('p' | 'P') => {
                self.cycle_protocol();
                ImagePreviewOutcome::ProtocolChanged
            }
            KeyCode::Char('o' | 'O') => ImagePreviewOutcome::OpenExternal,
            KeyCode::Char('d' | 's') => ImagePreviewOutcome::SaveAs,
            _ => ImagePreviewOutcome::Continue,
        }
    }

    /// Applies a relative vertical pan/scroll `delta` (negative = up, positive = down).
    pub fn handle_scroll(&mut self, delta: i32) -> ImagePreviewOutcome {
        if delta < 0 {
            let step = u16::try_from(delta.unsigned_abs()).unwrap_or(u16::MAX);
            self.pan_y = self.pan_y.saturating_sub(step);
        } else if delta > 0 {
            let step = u16::try_from(delta).unwrap_or(u16::MAX);
            let next = self.pan_y.saturating_add(step);
            self.pan_y = if !self.last_layout.is_empty() {
                next.min(self.last_layout.max_pan_y)
            } else {
                next
            };
        }
        ImagePreviewOutcome::Continue
    }

    /// Applies a relative horizontal pan `delta` (negative = left, positive = right).
    pub fn handle_horizontal_scroll(&mut self, delta: i32) -> ImagePreviewOutcome {
        if delta < 0 {
            let step = u16::try_from(delta.unsigned_abs()).unwrap_or(u16::MAX);
            self.pan_x = self.pan_x.saturating_sub(step);
        } else if delta > 0 {
            let step = u16::try_from(delta).unwrap_or(u16::MAX);
            let next = self.pan_x.saturating_add(step);
            self.pan_x = if !self.last_layout.is_empty() {
                next.min(self.last_layout.max_pan_x)
            } else {
                next
            };
        }
        ImagePreviewOutcome::Continue
    }

    /// Routes a primary mouse click at terminal `(col, row)` against `layout`.
    pub fn handle_mouse_click(
        &mut self,
        col: u16,
        row: u16,
        layout: &ImagePreviewLayout,
    ) -> ImagePreviewOutcome {
        if rect_contains(layout.close_button, col, row) {
            return ImagePreviewOutcome::Close;
        }
        if rect_contains(layout.prev_button, col, row) {
            return if self.prev_image() {
                ImagePreviewOutcome::PrevImage
            } else {
                ImagePreviewOutcome::Continue
            };
        }
        if rect_contains(layout.next_button, col, row) {
            return if self.next_image() {
                ImagePreviewOutcome::NextImage
            } else {
                ImagePreviewOutcome::Continue
            };
        }
        if rect_contains(layout.zoom_out_button, col, row) {
            self.zoom_out();
            return ImagePreviewOutcome::ZoomChanged;
        }
        if rect_contains(layout.zoom_in_button, col, row) {
            self.zoom_in();
            return ImagePreviewOutcome::ZoomChanged;
        }
        if rect_contains(layout.fit_button, col, row) {
            self.reset_fit();
            return ImagePreviewOutcome::ZoomChanged;
        }
        if rect_contains(layout.protocol_button, col, row) {
            self.cycle_protocol();
            return ImagePreviewOutcome::ProtocolChanged;
        }
        if rect_contains(layout.v_scrollbar, col, row) {
            if let Some(geom) = layout.v_scrollbar_geom {
                if let Some(new_offset) = self.scrollbar_drag.handle_click(0_u8, geom, row) {
                    self.pan_y = u16::try_from(new_offset).unwrap_or(u16::MAX);
                }
            }
            return ImagePreviewOutcome::Continue;
        }
        if rect_contains(layout.h_scrollbar, col, row) && layout.h_scrollbar.width > 1 {
            let rel = u32::from(col.saturating_sub(layout.h_scrollbar.x));
            let denom = u32::from(layout.h_scrollbar.width.saturating_sub(1));
            let target = (rel.saturating_mul(u32::from(layout.max_pan_x)) + denom / 2) / denom;
            self.pan_x = u16::try_from(target)
                .unwrap_or(layout.max_pan_x)
                .min(layout.max_pan_x);
            return ImagePreviewOutcome::Continue;
        }
        ImagePreviewOutcome::Continue
    }

    /// Updates vertical pan while dragging the vertical scrollbar thumb to `row`.
    pub fn handle_scrollbar_drag(&mut self, row: u16) -> ImagePreviewOutcome {
        if let Some(new_offset) = self.scrollbar_drag.update(row) {
            self.pan_y = u16::try_from(new_offset).unwrap_or(u16::MAX);
        }
        ImagePreviewOutcome::Continue
    }

    /// Ends any active vertical scrollbar drag gesture.
    pub fn handle_scrollbar_release(&mut self) {
        self.scrollbar_drag.end();
    }
}
