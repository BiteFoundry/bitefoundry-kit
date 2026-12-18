//! Rendering implementation for [`ImagePreviewState`] including `#crop:` pixel-layer
//! placement emission, `CellDiffOption::Skip` masking, vertical/horizontal scrollbars,
//! and clickable toolbar pills.

use bitefoundry_media::{
    ActivePixelGraphic, RenderedTerminalImage, TerminalGraphicsCaps, TerminalImageProtocol,
};
use bitefoundry_theme::SemanticStyles;
use bitefoundry_tui_chrome::truncate_width;
use bitefoundry_tui_mouse::{render_scrollbar, ScrollbarGeom, ScrollbarStyle};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::image_preview::{
    compute_image_viewport, crop_cache_key, ImagePreviewLayout, ImagePreviewState,
};
use crate::pixel::{
    mask_pixel_cells, rect_contains, render_modal_frame, render_pill, PixelLayerPlacement,
    PreviewStyles,
};

/// Borrowed rendering environment for [`render_image_preview_modal`].
#[derive(Debug, Clone, Copy)]
pub struct ImageRenderContext<'a> {
    pub semantic: &'a SemanticStyles,
    pub graphics_caps: TerminalGraphicsCaps,
    pub base_cache_key: &'a str,
    pub rendered: Option<&'a RenderedTerminalImage>,
    pub active_pixels: &'a [ActivePixelGraphic],
    pub hovered_pos: Option<(u16, u16)>,
}

impl<'a> ImageRenderContext<'a> {
    /// Creates an [`ImageRenderContext`] with default [`TerminalGraphicsCaps`] and no active pixels.
    #[must_use]
    pub fn new(
        semantic: &'a SemanticStyles,
        base_cache_key: &'a str,
        rendered: Option<&'a RenderedTerminalImage>,
    ) -> Self {
        Self {
            semantic,
            graphics_caps: TerminalGraphicsCaps::default(),
            base_cache_key,
            rendered,
            active_pixels: &[],
            hovered_pos: None,
        }
    }

    /// Sets the terminal graphics capabilities used for Sixel safety row calculation and badges.
    #[must_use]
    pub const fn with_graphics_caps(mut self, graphics_caps: TerminalGraphicsCaps) -> Self {
        self.graphics_caps = graphics_caps;
        self
    }

    /// Supplies active terminal pixel placements from the previous frame so matching cells
    /// are masked with [`CellDiffOption::Skip`](ratatui::buffer::CellDiffOption::Skip).
    #[must_use]
    pub const fn with_active_pixels(mut self, active_pixels: &'a [ActivePixelGraphic]) -> Self {
        self.active_pixels = active_pixels;
        self
    }

    /// Supplies the current mouse hover coordinates `(col, row)` for pill hover highlighting.
    #[must_use]
    pub const fn with_hovered_pos(mut self, hovered_pos: Option<(u16, u16)>) -> Self {
        self.hovered_pos = hovered_pos;
        self
    }
}

/// Optional header and toolbar controls. Existing entry points enable both hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageRenderOptions {
    pub show_close_hint: bool,
    pub protocol_button_enabled: bool,
}
impl Default for ImageRenderOptions {
    fn default() -> Self {
        Self {
            show_close_hint: true,
            protocol_button_enabled: true,
        }
    }
}

/// Renders [`ImagePreviewState`] into a [`ratatui::Frame`] and returns its [`ImagePreviewLayout`].
pub fn draw_image_preview_modal(
    frame: &mut Frame,
    area: Rect,
    state: &mut ImagePreviewState,
    ctx: &ImageRenderContext<'_>,
    pending_pixels: &mut Vec<PixelLayerPlacement>,
) -> ImagePreviewLayout {
    render_image_preview_modal(frame.buffer_mut(), area, state, ctx, pending_pixels)
}

/// Renders [`ImagePreviewState`] into a [`ratatui::Frame`] and returns its [`ImagePreviewLayout`].
pub fn draw_image_preview_modal_with_options(
    frame: &mut Frame,
    area: Rect,
    state: &mut ImagePreviewState,
    ctx: &ImageRenderContext<'_>,
    pending_pixels: &mut Vec<PixelLayerPlacement>,
    options: ImageRenderOptions,
) -> ImagePreviewLayout {
    render_image_preview_modal_with_options(
        frame.buffer_mut(),
        area,
        state,
        ctx,
        pending_pixels,
        options,
    )
}

/// Renders a centered, CJK-safe image preview modal into `buf`, appending any pixel-protocol
/// placement (with `#crop:` key when panned/zoomed) to `pending_pixels` and masking active
/// pixel cells with [`CellDiffOption::Skip`](ratatui::buffer::CellDiffOption::Skip).
pub fn render_image_preview_modal(
    buf: &mut Buffer,
    area: Rect,
    state: &mut ImagePreviewState,
    ctx: &ImageRenderContext<'_>,
    pending_pixels: &mut Vec<PixelLayerPlacement>,
) -> ImagePreviewLayout {
    render_image_preview_modal_with_options(
        buf,
        area,
        state,
        ctx,
        pending_pixels,
        ImageRenderOptions::default(),
    )
}

/// Renders a centered, CJK-safe image preview modal into `buf`, appending any pixel-protocol
/// placement (with `#crop:` key when panned/zoomed) to `pending_pixels` and masking active
/// pixel cells with [`CellDiffOption::Skip`](ratatui::buffer::CellDiffOption::Skip).
pub fn render_image_preview_modal_with_options(
    buf: &mut Buffer,
    area: Rect,
    state: &mut ImagePreviewState,
    ctx: &ImageRenderContext<'_>,
    pending_pixels: &mut Vec<PixelLayerPlacement>,
    options: ImageRenderOptions,
) -> ImagePreviewLayout {
    let area = area.intersection(buf.area);
    let rect = ImagePreviewState::modal_rect(area);
    if rect.width < 4 || rect.height < 3 {
        let empty = ImagePreviewLayout::default();
        state.last_layout = empty;
        return empty;
    }

    let styles = PreviewStyles::from_semantic(ctx.semantic);
    let close_label = if !options.show_close_hint {
        "✕"
    } else if styles.supports_tonal {
        " ✕ Esc "
    } else {
        "[✕ Esc]"
    };
    let close_w = u16::try_from(close_label.width()).unwrap_or(7);
    let show_close_pill = rect.width > close_w.saturating_add(4);
    let title_budget = usize::from(
        rect.width
            .saturating_sub(2 + if show_close_pill { close_w + 2 } else { 0 }),
    );

    let proto_label = ctx.graphics_caps.protocol.label();
    let title = if state.count == 0 {
        " Image Preview ".to_string()
    } else {
        let dim_info = match ctx.rendered {
            Some(img) => format!(" · {}x{} {}", img.width_px, img.height_px, img.format_label),
            None => String::new(),
        };
        let display_title = if state.title.trim().is_empty() {
            "Image"
        } else {
            state.title.as_str()
        };
        format!(
            " {} ({}/{}){} · {}% [{}] ",
            display_title,
            state.index.saturating_add(1).min(state.count),
            state.count,
            dim_info,
            state.zoom_pct,
            proto_label
        )
    };

    let inner = render_modal_frame(buf, area, rect, &title, title_budget, &styles);

    let mut layout = ImagePreviewLayout {
        modal: rect,
        ..ImagePreviewLayout::default()
    };

    if show_close_pill {
        let close_x = rect.right().saturating_sub(close_w + 1);
        let close_rect = Rect::new(close_x, rect.y, close_w, 1);
        let hovered = ctx
            .hovered_pos
            .is_some_and(|(hc, hr)| rect_contains(close_rect, hc, hr));
        let close_style = if hovered {
            styles.hovered_pill
        } else {
            styles.close_pill
        };
        render_pill(buf, close_rect, close_label, close_style);
        layout.close_button = close_rect;
    }

    if inner.width == 0 || inner.height < 2 {
        state.last_layout = layout;
        return layout;
    }

    let img_area = Rect::new(
        inner.x,
        inner.y,
        inner.width,
        inner.height.saturating_sub(1),
    );
    let footer_area = Rect::new(
        inner.x,
        inner.y.saturating_add(inner.height.saturating_sub(1)),
        inner.width,
        1,
    );
    layout.viewport = img_area;

    if state.count == 0 {
        Paragraph::new(Span::styled(" No image to display", styles.muted)).render(img_area, buf);
    } else if let Some(rendered) = ctx.rendered {
        let is_pixel = rendered.protocol.is_pixel() && rendered.pixel_payload.is_some();
        let total_rows = if is_pixel {
            rendered.rows
        } else {
            u16::try_from(rendered.lines.len()).unwrap_or(u16::MAX)
        };
        let total_cols = rendered.cols;
        let reserve_sixel_row = is_pixel
            && !ctx.graphics_caps.cell_px_exact
            && rendered.protocol == TerminalImageProtocol::Sixel;

        let vp = compute_image_viewport(
            img_area,
            total_cols,
            total_rows,
            state.pan_x,
            state.pan_y,
            reserve_sixel_row,
        );
        state.pan_x = vp.pan_x;
        state.pan_y = vp.pan_y;
        layout.image_rect = vp.target_rect;
        layout.max_pan_x = vp.max_pan_x;
        layout.max_pan_y = vp.max_pan_y;

        if is_pixel {
            let effective_key = crop_cache_key(
                ctx.base_cache_key,
                vp.pan_x,
                vp.pan_y,
                vp.avail_w,
                vp.avail_h,
                total_cols,
                total_rows,
            );
            let placement =
                PixelLayerPlacement::new(effective_key, vp.target_rect, rendered.protocol, None);
            if placement.matches_active(ctx.active_pixels)
                && vp.target_rect.width > 0
                && vp.target_rect.height > 0
            {
                mask_pixel_cells(buf, vp.target_rect);
            }
            pending_pixels.push(placement);
        } else if vp.target_rect.width > 0 && vp.target_rect.height > 0 {
            let start = usize::from(vp.pan_y).min(rendered.lines.len());
            let end = start
                .saturating_add(usize::from(vp.target_rect.height))
                .min(rendered.lines.len());
            let visible_lines: Vec<Line<'static>> = rendered.lines[start..end].to_vec();
            Paragraph::new(visible_lines)
                .scroll((0, vp.pan_x))
                .render(vp.target_rect, buf);
        }

        if vp.show_v_scrollbar {
            let sb_area = Rect::new(
                img_area.right().saturating_sub(1),
                img_area.y,
                1,
                vp.avail_h.max(1),
            );
            let geom = ScrollbarGeom::new(
                sb_area,
                usize::from(total_rows),
                usize::from(vp.avail_h),
                usize::from(vp.pan_y),
            );
            render_scrollbar(
                buf,
                geom,
                styles.accent,
                styles.muted,
                ScrollbarStyle::TrackAndThumb,
            );
            layout.v_scrollbar = sb_area;
            layout.v_scrollbar_geom = Some(geom);
        }

        if vp.show_h_scrollbar {
            let h_area = Rect::new(
                img_area.x,
                img_area.y.saturating_add(vp.avail_h),
                vp.avail_w,
                1,
            );
            render_horizontal_scrollbar(buf, h_area, total_cols, vp.avail_w, vp.pan_x, &styles);
            layout.h_scrollbar = h_area;
        }
    } else if let Some(ref err) = state.error {
        Paragraph::new(Span::styled(
            format!(" Failed to load/decode image: {err}"),
            styles.error,
        ))
        .render(img_area, buf);
    } else {
        Paragraph::new(Span::styled(" Loading image…", styles.muted)).render(img_area, buf);
    }

    render_image_toolbar(
        buf,
        footer_area,
        ctx.hovered_pos,
        &styles,
        state,
        &mut layout,
        options,
    );
    state.last_layout = layout;
    layout
}

fn render_horizontal_scrollbar(
    buf: &mut Buffer,
    area: Rect,
    total_cols: u16,
    avail_w: u16,
    pan_x: u16,
    styles: &PreviewStyles,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let track_w = usize::from(area.width);
    let max_pan = usize::from(total_cols.saturating_sub(avail_w));
    let thumb_w = if total_cols == 0 {
        track_w
    } else {
        ((usize::from(avail_w.max(1)) * track_w) / usize::from(total_cols)).clamp(1, track_w)
    };
    let travel = track_w.saturating_sub(thumb_w);
    let thumb_start = if max_pan == 0 || travel == 0 {
        0
    } else {
        ((usize::from(pan_x.min(total_cols)) * travel) / max_pan).min(travel)
    };

    for offset in 0..track_w {
        let x = area.x.saturating_add(u16::try_from(offset).unwrap_or(0));
        if let Some(cell) = buf.cell_mut((x, area.y)) {
            if offset >= thumb_start && offset < thumb_start + thumb_w {
                cell.set_symbol("━").set_style(styles.accent);
            } else {
                cell.set_symbol("─").set_style(styles.muted);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarPill {
    Prev,
    Next,
    ZoomOut,
    ZoomIn,
    Fit,
    Protocol,
}

impl ImagePreviewState {
    /// Sets the visibility of the open shortcut in the footer.
    #[must_use]
    pub const fn with_open_hint(mut self, show: bool) -> Self {
        self.show_open_hint = show;
        self
    }

    /// Sets the visibility of the save shortcut in the footer.
    #[must_use]
    pub const fn with_save_hint(mut self, show: bool) -> Self {
        self.show_save_hint = show;
        self
    }
}

fn render_image_toolbar(
    buf: &mut Buffer,
    area: Rect,
    hovered_pos: Option<(u16, u16)>,
    styles: &PreviewStyles,
    state: &ImagePreviewState,
    layout: &mut ImagePreviewLayout,
    options: ImageRenderOptions,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let pills: [(&str, ToolbarPill); 6] = if styles.supports_tonal {
        [
            (" ← ", ToolbarPill::Prev),
            (" → ", ToolbarPill::Next),
            (" − ", ToolbarPill::ZoomOut),
            (" + ", ToolbarPill::ZoomIn),
            (" Fit ", ToolbarPill::Fit),
            (" Protocol ", ToolbarPill::Protocol),
        ]
    } else {
        [
            ("[←]", ToolbarPill::Prev),
            ("[→]", ToolbarPill::Next),
            ("[-]", ToolbarPill::ZoomOut),
            ("[+]", ToolbarPill::ZoomIn),
            ("[Fit]", ToolbarPill::Fit),
            ("[Protocol]", ToolbarPill::Protocol),
        ]
    };

    let mut x = area.x.saturating_add(1).min(area.right());
    for (idx, (label, kind)) in pills.into_iter().enumerate() {
        if matches!(kind, ToolbarPill::Protocol) && !options.protocol_button_enabled {
            continue;
        }
        let gap: u16 = if idx == 0 { 0 } else { 1 };
        let w = u16::try_from(label.width()).unwrap_or(u16::MAX);
        if x.saturating_add(gap).saturating_add(w) > area.right() {
            break;
        }
        x = x.saturating_add(gap);
        let pill_rect = Rect::new(x, area.y, w, 1);
        let hovered = hovered_pos.is_some_and(|(hc, hr)| rect_contains(pill_rect, hc, hr));
        let pill_style = if hovered {
            styles.hovered_pill
        } else {
            styles.accent_pill
        };
        render_pill(buf, pill_rect, label, pill_style);
        match kind {
            ToolbarPill::Prev => layout.prev_button = pill_rect,
            ToolbarPill::Next => layout.next_button = pill_rect,
            ToolbarPill::ZoomOut => layout.zoom_out_button = pill_rect,
            ToolbarPill::ZoomIn => layout.zoom_in_button = pill_rect,
            ToolbarPill::Fit => layout.fit_button = pill_rect,
            ToolbarPill::Protocol => layout.protocol_button = pill_rect,
        }
        x = x.saturating_add(w);
    }

    let rem = area.right().saturating_sub(x);
    if rem >= 4 {
        let open = if state.show_open_hint {
            " · o: Open"
        } else {
            ""
        };
        let save = if state.show_save_hint {
            " · d: Save"
        } else {
            ""
        };
        let close = if options.show_close_hint {
            " · Esc/q/v: Close"
        } else {
            ""
        };
        let hint = format!("  ↑↓/Wheel: Scroll{open}{save}{close} ");
        Paragraph::new(Span::styled(
            truncate_width(&hint, usize::from(rem)),
            styles.muted,
        ))
        .render(Rect::new(x, area.y, rem, 1), buf);
    }
}
