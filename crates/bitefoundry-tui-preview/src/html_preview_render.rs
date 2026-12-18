//! Rendering implementation for [`HtmlPreviewState`] including inline graphic
//! decoding/caching, pixel-layer placement emission, and `CellDiffOption::Skip` masking.

use std::borrow::Cow;
use std::sync::Arc;

use bitefoundry_html::HtmlTheme;
use bitefoundry_media::{
    color_to_rgb, decode_and_render_for_protocol, rewrite_kitty_image_id, ActivePixelGraphic,
    FitBox, TerminalGraphicsCaps, TerminalImageProtocol, DEFAULT_PREVIEW_BG_RGB,
};
use bitefoundry_theme::{SemanticStyles, ThemeTokens};
use bitefoundry_tui_chrome::truncate_width;
use bitefoundry_tui_mouse::{render_scrollbar, ScrollbarGeom, ScrollbarStyle};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::html_preview::{
    CachedHtmlGraphic, HtmlPreviewLayout, HtmlPreviewMode, HtmlPreviewState,
};
use crate::pixel::{
    mask_pixel_cells, rect_contains, render_modal_frame, render_pill, PixelLayerPlacement,
    PreviewStyles,
};

/// Maps [`ThemeTokens`] onto a [`bitefoundry_html::HtmlTheme`] render palette.
#[must_use]
pub fn html_theme_from_tokens(tokens: &ThemeTokens) -> HtmlTheme {
    if tokens.no_color {
        return HtmlTheme::no_color();
    }
    let focus_fg = if tokens.ansi16_only {
        Color::Black
    } else if tokens.bg_elevated != Color::Reset {
        tokens.bg_elevated
    } else if tokens.is_light() {
        Color::White
    } else {
        Color::Black
    };
    HtmlTheme {
        text: tokens.fg_primary,
        muted: tokens.fg_muted,
        heading: tokens.accent_soft,
        accent: tokens.accent,
        link: tokens.accent,
        code_fg: tokens.code_fg,
        code_bg: tokens.bg_code,
        quote_border: tokens.fg_subtle,
        border: tokens.border,
        control_fg: tokens.fg_primary,
        control_bg: tokens.bg_selected,
        focus_fg,
        focus_bg: tokens.accent,
        raw_tag: tokens.accent_soft,
        raw_attr: tokens.code_fg,
    }
}

/// Maps [`SemanticStyles`] onto a [`bitefoundry_html::HtmlTheme`] render palette.
#[must_use]
pub fn html_theme_from_semantic(semantic: &SemanticStyles) -> HtmlTheme {
    html_theme_from_tokens(semantic.tokens())
}

/// Extension trait enabling `HtmlTheme::from_semantic(&semantic)` and `HtmlTheme::from_tokens(&tokens)`.
pub trait HtmlThemeExt {
    /// Builds an [`HtmlTheme`] from a [`SemanticStyles`] palette.
    fn from_semantic(semantic: &SemanticStyles) -> HtmlTheme;
    /// Builds an [`HtmlTheme`] from a [`ThemeTokens`] palette.
    fn from_tokens(tokens: &ThemeTokens) -> HtmlTheme;
}

impl HtmlThemeExt for HtmlTheme {
    fn from_semantic(semantic: &SemanticStyles) -> HtmlTheme {
        html_theme_from_semantic(semantic)
    }

    fn from_tokens(tokens: &ThemeTokens) -> HtmlTheme {
        html_theme_from_tokens(tokens)
    }
}

/// Borrowed rendering environment for [`render_html_preview_modal`].
#[derive(Debug, Clone, Copy)]
pub struct HtmlRenderContext<'a> {
    pub semantic: &'a SemanticStyles,
    pub graphics_caps: TerminalGraphicsCaps,
    pub active_pixels: &'a [ActivePixelGraphic],
    pub hovered_pos: Option<(u16, u16)>,
}

impl<'a> HtmlRenderContext<'a> {
    /// Creates an [`HtmlRenderContext`] with default [`TerminalGraphicsCaps`] and no active pixels.
    #[must_use]
    pub fn new(semantic: &'a SemanticStyles) -> Self {
        Self {
            semantic,
            graphics_caps: TerminalGraphicsCaps::default(),
            active_pixels: &[],
            hovered_pos: None,
        }
    }

    /// Sets the terminal graphics capabilities used for inline HTML graphics.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeaderPill {
    Mode,
    Browser,
    Close,
}

/// Renders [`HtmlPreviewState`] into a [`ratatui::Frame`] and returns its [`HtmlPreviewLayout`].
pub fn draw_html_preview_modal(
    frame: &mut Frame,
    area: Rect,
    state: &mut HtmlPreviewState,
    ctx: &HtmlRenderContext<'_>,
    pending_pixels: &mut Vec<PixelLayerPlacement>,
) -> HtmlPreviewLayout {
    render_html_preview_modal(frame.buffer_mut(), area, state, ctx, pending_pixels)
}

/// Renders a centered, CJK-safe HTML/Markdown preview modal into `buf`, appending any
/// inline terminal pixel placements to `pending_pixels` and masking already-active pixel
/// regions with [`CellDiffOption::Skip`](ratatui::buffer::CellDiffOption::Skip).
pub fn render_html_preview_modal(
    buf: &mut Buffer,
    area: Rect,
    state: &mut HtmlPreviewState,
    ctx: &HtmlRenderContext<'_>,
    pending_pixels: &mut Vec<PixelLayerPlacement>,
) -> HtmlPreviewLayout {
    let area = area.intersection(buf.area);
    let rect = HtmlPreviewState::modal_rect(area);
    if rect.width < 4 || rect.height < 3 {
        let empty = HtmlPreviewLayout::default();
        state.last_layout = empty;
        return empty;
    }

    let styles = PreviewStyles::from_semantic(ctx.semantic);
    let (mode_pill, browser_pill, close_pill) = if styles.supports_tonal {
        (
            match state.mode() {
                HtmlPreviewMode::Raw => " m Rich ",
                HtmlPreviewMode::Rich => " m Raw ",
            },
            " o Browser ",
            " ✕ Esc ",
        )
    } else {
        (
            match state.mode() {
                HtmlPreviewMode::Raw => "[m: Rich]",
                HtmlPreviewMode::Rich => "[m: Raw]",
            },
            "[o: Browser]",
            "[✕ Esc]",
        )
    };
    let close_pill = if state.close_pill_compact {
        "✕"
    } else {
        close_pill
    };
    let pills: [(&str, HeaderPill); 3] = [
        (mode_pill, HeaderPill::Mode),
        (browser_pill, HeaderPill::Browser),
        (close_pill, HeaderPill::Close),
    ];

    let mut visible_pills: Vec<(&str, HeaderPill, u16)> = Vec::new();
    let mut pills_w = 0u16;
    for &(label, kind) in pills.iter().rev() {
        if kind == HeaderPill::Browser && !state.show_browser_hint {
            continue;
        }
        let w = u16::try_from(label.width()).unwrap_or(u16::MAX);
        let sep = if visible_pills.is_empty() { 0 } else { 1 };
        if rect.width
            > pills_w
                .saturating_add(w)
                .saturating_add(sep)
                .saturating_add(10)
        {
            visible_pills.push((label, kind, w));
            pills_w = pills_w.saturating_add(w).saturating_add(sep);
        }
    }
    visible_pills.reverse();

    let title_budget = usize::from(
        rect.width
            .saturating_sub(2 + if pills_w > 0 { pills_w + 2 } else { 0 }),
    );

    let mode_badge = state.mode().badge(state.session.source_kind());
    let js_badge = if state.session.js_active {
        " · JS"
    } else {
        ""
    };
    let title = format!(" {} [{}{}] ", state.title(), mode_badge, js_badge);
    let inner = render_modal_frame(buf, area, rect, &title, title_budget, &styles);

    let mut layout = HtmlPreviewLayout {
        modal: rect,
        ..HtmlPreviewLayout::default()
    };

    if !visible_pills.is_empty() {
        let mut x = rect.right().saturating_sub(pills_w + 1);
        for (idx, (label, kind, w)) in visible_pills.into_iter().enumerate() {
            if idx > 0 {
                x = x.saturating_add(1);
            }
            let pill_rect = Rect::new(x, rect.y, w, 1);
            let hovered = ctx
                .hovered_pos
                .is_some_and(|(hc, hr)| rect_contains(pill_rect, hc, hr));
            let pill_style = if hovered {
                styles.hovered_pill
            } else if kind == HeaderPill::Close {
                styles.close_pill
            } else {
                styles.accent_pill
            };
            render_pill(buf, pill_rect, label, pill_style);
            match kind {
                HeaderPill::Mode => layout.mode_button = pill_rect,
                HeaderPill::Browser => layout.browser_button = pill_rect,
                HeaderPill::Close => layout.close_button = pill_rect,
            }
            x = x.saturating_add(w);
        }
    }

    if inner.width == 0 || inner.height < 2 {
        state.last_layout = layout;
        return layout;
    }

    let status_text = state.session.last_status.clone().or_else(|| {
        state
            .last_served_url
            .as_ref()
            .map(|u| format!("Serving: {u}"))
    });
    let has_status = status_text.is_some() && inner.height >= 3;
    let reserved_bottom = u16::from(has_status) + u16::from(state.show_footer_hint);
    let viewport_h = inner.height.saturating_sub(reserved_bottom);
    let content_w = if inner.width > 12 {
        inner.width.saturating_sub(1)
    } else {
        inner.width
    };

    let html_theme = html_theme_from_semantic(ctx.semantic);
    let focused_idx = state.session.focused_control;
    let initial_scroll_y = state.session.scroll_y;
    let raw_mode = state.session.raw_mode;
    let ensure_focus_visible = state.ensure_focus_visible;
    let show_urls = state.show_link_urls;
    let vh = usize::from(viewport_h);

    let (mut visible_lines, visible_graphics, total_lines, vis_top, vis_bot, max_scroll_y) = {
        let rendered = state
            .session
            .render(content_w.max(1), &html_theme, show_urls);
        let total_lines = rendered.lines.len();
        let focused_line = focused_idx
            .and_then(|idx| rendered.controls.get(idx))
            .map(|c| c.line);

        let jump = state.search.locate(&rendered.lines);
        let mut scroll_y = jump.unwrap_or(initial_scroll_y);
        if ensure_focus_visible && jump.is_none() {
            if let Some(fline) = focused_line {
                let sy = usize::from(scroll_y);
                if fline < sy {
                    scroll_y = u16::try_from(fline).unwrap_or(u16::MAX);
                } else if vh > 0 && fline >= sy.saturating_add(vh) {
                    let target = fline.saturating_sub(vh.saturating_sub(1));
                    scroll_y = u16::try_from(target).unwrap_or(u16::MAX);
                }
            }
        }
        let max_scroll_y = u16::try_from(total_lines.saturating_sub(vh)).unwrap_or(u16::MAX);
        scroll_y = scroll_y.min(max_scroll_y);

        let vis_top = usize::from(scroll_y);
        let vis_bot = vis_top.saturating_add(vh);
        let slice_start = vis_top.min(total_lines);
        let slice_end = vis_bot.min(total_lines);
        let mut visible_lines: Vec<Line<'static>> = rendered.lines[slice_start..slice_end].to_vec();
        state.search.highlight(slice_start, &mut visible_lines);
        let visible_graphics: Vec<_> = if raw_mode || viewport_h == 0 {
            Vec::new()
        } else {
            rendered
                .graphics
                .iter()
                .filter(|g| {
                    g.line_count > 0
                        && g.line_start.saturating_add(g.line_count) > vis_top
                        && g.line_start < vis_bot
                })
                .cloned()
                .collect()
        };
        (
            visible_lines,
            visible_graphics,
            total_lines,
            vis_top,
            vis_bot,
            max_scroll_y,
        )
    };
    state.ensure_focus_visible = false;
    state.session.scroll_y = u16::try_from(vis_top).unwrap_or(u16::MAX);

    let content_area = Rect::new(inner.x, inner.y, content_w, viewport_h);
    layout.viewport = content_area;
    layout.total_lines = total_lines;
    layout.max_scroll_y = max_scroll_y;

    let bg_rgb = color_to_rgb(styles.bg, DEFAULT_PREVIEW_BG_RGB);
    let mut pixel_skip_rects: Vec<Rect> = Vec::new();
    let mut kitty_slot_index: u32 = 0;

    // Entries decoded for another width or protocol are unreachable until the terminal is resized
    // back; dropping them keeps a resize from accumulating one decoded copy per width.
    state.graphic_cache.retain(|k, _| {
        k.1 == content_w
            && k.2 == ctx.graphics_caps.protocol
            && k.3 == ctx.graphics_caps.cell_px_exact
    });
    let mut prev_cropped = std::mem::take(&mut state.cropped_payloads);

    for g in &visible_graphics {
        let g_start = g.line_start;
        let g_end = g.line_start.saturating_add(g.line_count);
        let cache_k = (
            g.node_id.0,
            content_w,
            ctx.graphics_caps.protocol,
            ctx.graphics_caps.cell_px_exact,
        );
        let needs_decode = state.graphic_cache.get(&cache_k).is_none_or(|c| {
            c.cell_px != ctx.graphics_caps.cell_px
                || c.bg_rgb != bg_rgb
                || !Arc::ptr_eq(&c.source_bytes, &g.image_bytes)
        });
        if needs_decode {
            state.graphic_cache.remove(&cache_k);
            let slot_rows = u16::try_from(g.line_count.max(1)).unwrap_or(u16::MAX);
            let fit = FitBox::fixed(content_w.max(1), slot_rows);
            if let Ok(rendered_img) =
                decode_and_render_for_protocol(&g.image_bytes, fit, bg_rgb, ctx.graphics_caps)
            {
                state.graphic_cache.insert(
                    cache_k,
                    CachedHtmlGraphic {
                        source_bytes: Arc::clone(&g.image_bytes),
                        cell_px: ctx.graphics_caps.cell_px,
                        bg_rgb,
                        rendered: rendered_img,
                    },
                );
            }
        }

        let Some(cached) = state.graphic_cache.get(&cache_k) else {
            continue;
        };
        let rendered_img = &cached.rendered;
        let slice_start = g_start.max(vis_top);
        let slice_end = g_end.min(vis_bot);

        if !rendered_img.protocol.is_pixel() {
            for doc_line in slice_start..slice_end {
                let vis_idx = doc_line - vis_top;
                let g_offset = doc_line - g_start;
                if let Some(slot) = visible_lines.get_mut(vis_idx) {
                    *slot = rendered_img
                        .lines
                        .get(g_offset)
                        .cloned()
                        .unwrap_or_default();
                }
            }
        } else {
            for doc_line in slice_start..slice_end {
                let vis_idx = doc_line - vis_top;
                if let Some(slot) = visible_lines.get_mut(vis_idx) {
                    *slot = Line::default();
                }
            }
            let vis_rows = u16::try_from(slice_end.saturating_sub(slice_start)).unwrap_or(u16::MAX);
            let crop_y = u16::try_from(slice_start.saturating_sub(g_start)).unwrap_or(u16::MAX);
            let screen_y = content_area
                .y
                .saturating_add(u16::try_from(slice_start.saturating_sub(vis_top)).unwrap_or(0));

            let Some((draw_cols, draw_rows)) =
                rendered_img.viewport_pixel_dims(0, crop_y, content_w, vis_rows)
            else {
                continue;
            };
            let draw_w = draw_cols.min(content_w);
            let draw_h = draw_rows.min(vis_rows);
            if draw_w == 0 || draw_h == 0 {
                continue;
            }
            let pixel_key = format!(
                "html:n{}:v{}:w{}:r{}x{}:{}:px{:?}:exact{}:bg{bg_rgb:?}:fg{:?}:accent{:?}:c{},{}",
                g.node_id.0,
                state.session.dom_version(),
                content_w,
                rendered_img.cols,
                rendered_img.rows,
                rendered_img.protocol.as_str(),
                ctx.graphics_caps.cell_px,
                ctx.graphics_caps.cell_px_exact,
                html_theme.text,
                html_theme.accent,
                crop_y,
                vis_rows
            );

            // A cropped viewport costs a crop + re-encode per call; while the same crop of the
            // same decode stays on screen, reuse last frame's payload instead.
            let is_crop = crop_y != 0 || vis_rows < rendered_img.rows;
            let memo_idx = (is_crop && !needs_decode)
                .then(|| {
                    prev_cropped
                        .iter()
                        .position(|(k, i, _)| *k == pixel_key && *i == kitty_slot_index)
                })
                .flatten();
            let payload = if let Some(idx) = memo_idx {
                let entry = prev_cropped.swap_remove(idx);
                let payload = Arc::clone(&entry.2);
                state.cropped_payloads.push(entry);
                payload
            } else {
                let Some((raw, _, _)) =
                    rendered_img.viewport_pixel_payload(0, crop_y, content_w, vis_rows)
                else {
                    continue;
                };
                let rewritten = if rendered_img.protocol == TerminalImageProtocol::Kitty {
                    match rewrite_kitty_image_id(Cow::Borrowed(&raw), kitty_slot_index) {
                        Cow::Owned(rewritten) => Some(Arc::from(rewritten)),
                        Cow::Borrowed(_) => None,
                    }
                } else {
                    None
                };
                let payload = rewritten.unwrap_or(raw);
                if is_crop {
                    state.cropped_payloads.push((
                        pixel_key.clone(),
                        kitty_slot_index,
                        Arc::clone(&payload),
                    ));
                }
                payload
            };
            if rendered_img.protocol == TerminalImageProtocol::Kitty {
                kitty_slot_index = kitty_slot_index.saturating_add(1);
            }

            let draw_rect = Rect::new(content_area.x, screen_y, draw_w, draw_h);
            let placement = PixelLayerPlacement::new(
                pixel_key,
                draw_rect,
                rendered_img.protocol,
                Some(payload),
            );
            if placement.matches_active(ctx.active_pixels) {
                pixel_skip_rects.push(draw_rect);
            }
            pending_pixels.push(placement);
        }
    }

    if total_lines == 0 && viewport_h > 0 {
        Paragraph::new(Span::styled(" (Empty document)", styles.muted)).render(content_area, buf);
    } else if viewport_h > 0 {
        Paragraph::new(visible_lines)
            .style(styles.surface)
            .render(content_area, buf);
    }

    for skip_rect in pixel_skip_rects {
        mask_pixel_cells(buf, skip_rect);
    }

    if total_lines > vh && inner.width > content_w && viewport_h > 0 {
        let sb_area = Rect::new(inner.right().saturating_sub(1), inner.y, 1, viewport_h);
        let geom = ScrollbarGeom::new(
            sb_area,
            total_lines,
            vh,
            usize::from(state.session.scroll_y),
        );
        render_scrollbar(
            buf,
            geom,
            styles.accent,
            styles.muted,
            ScrollbarStyle::TrackAndThumb,
        );
        layout.scrollbar = sb_area;
        layout.scrollbar_geom = Some(geom);
    }

    if let Some(status) = status_text.filter(|_| has_status) {
        let status_area = Rect::new(inner.x, inner.y.saturating_add(viewport_h), inner.width, 1);
        Paragraph::new(Span::styled(
            truncate_width(&format!(" ℹ {status}"), usize::from(status_area.width)),
            styles.status,
        ))
        .render(status_area, buf);
    }

    if !state.show_footer_hint {
        state.last_layout = layout;
        return layout;
    }
    let footer_area = Rect::new(
        inner.x,
        inner.y.saturating_add(inner.height.saturating_sub(1)),
        inner.width,
        1,
    );
    let footer = if state.is_editing_input() {
        " Editing input · Type text · Backspace: Delete · Enter/Esc: Finish · Tab: Next ".to_owned()
    } else {
        let browser = if state.show_browser_hint {
            " · o: Browser"
        } else {
            ""
        };
        let copy = if state.show_copy_hint {
            " · y: Copy"
        } else {
            ""
        };
        format!(
            " Tab/⇧Tab: Focus · Enter/Click: Activate · m: Raw/Rich{browser}{copy} · Esc/q: Close "
        )
    };
    Paragraph::new(Span::styled(
        truncate_width(&footer, usize::from(footer_area.width)),
        styles.muted,
    ))
    .render(footer_area, buf);

    state.last_layout = layout;
    layout
}
