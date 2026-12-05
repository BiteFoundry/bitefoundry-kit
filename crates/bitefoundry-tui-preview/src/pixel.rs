//! Shared pixel-layer placement helpers, `CellDiffOption::Skip` buffer masking,
//! and elevated modal surface styling shared by HTML and Image preview modals.

use std::sync::Arc;

use bitefoundry_media::{ActivePixelGraphic, PixelPlacement, TerminalImageProtocol};
use bitefoundry_theme::SemanticStyles;
use bitefoundry_tui_chrome::{clear_box_area, truncate_width};
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph, Widget};

/// Desired terminal pixel graphic placement emitted while rendering a preview modal.
///
/// Converts cleanly into [`bitefoundry_media::PixelPlacement`] ([`ActivePixelGraphic`])
/// for frame-to-frame reconciliation via [`bitefoundry_media::PixelLayerTracker`], while
/// optionally carrying a pre-encoded escape `payload` (used by inline HTML graphics that
/// are not stored in the caller's outer image cache).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PixelLayerPlacement {
    pub cache_key: String,
    pub rect: Rect,
    pub protocol: TerminalImageProtocol,
    pub payload: Option<Arc<str>>,
}

impl PixelLayerPlacement {
    /// Creates a new [`PixelLayerPlacement`] with an optional pre-encoded escape `payload`.
    #[must_use]
    pub fn new(
        cache_key: impl Into<String>,
        rect: Rect,
        protocol: TerminalImageProtocol,
        payload: Option<Arc<str>>,
    ) -> Self {
        Self {
            cache_key: cache_key.into(),
            rect,
            protocol,
            payload,
        }
    }

    /// Converts this placement into a [`bitefoundry_media::PixelPlacement`] for
    /// [`bitefoundry_media::PixelLayerTracker`].
    #[must_use]
    pub fn to_pixel_placement(&self) -> PixelPlacement {
        ActivePixelGraphic::new(
            self.cache_key.clone(),
            self.rect,
            self.protocol,
            self.payload.as_deref().map_or(0, str::len),
        )
    }

    /// Returns `true` when `active_pixels` already holds a matching placement on screen
    /// (same `cache_key`, `rect`, and `protocol`), meaning its terminal cells should be
    /// masked with [`CellDiffOption::Skip`] during Ratatui diffing.
    #[must_use]
    pub fn matches_active(&self, active_pixels: &[ActivePixelGraphic]) -> bool {
        active_pixels.iter().any(|entry| {
            entry.cache_key == self.cache_key
                && entry.rect == self.rect
                && entry.protocol == self.protocol
        })
    }
}

impl From<&PixelLayerPlacement> for ActivePixelGraphic {
    fn from(value: &PixelLayerPlacement) -> Self {
        value.to_pixel_placement()
    }
}

/// Marks every buffer cell inside `rect` (clamped to `buf.area`) with
/// [`CellDiffOption::Skip`] so Ratatui does not overwrite already-painted terminal
/// pixel graphics (Kitty / iTerm2 / Sixel) on redraw.
pub fn mask_pixel_cells(buf: &mut Buffer, rect: Rect) {
    let clipped = rect.intersection(buf.area);
    if clipped.width == 0 || clipped.height == 0 {
        return;
    }
    for y in clipped.top()..clipped.bottom() {
        for x in clipped.left()..clipped.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_diff_option(CellDiffOption::Skip);
            }
        }
    }
}

/// Returns `true` when screen coordinate `(col, row)` falls inside non-empty `rect`.
#[must_use]
pub const fn rect_contains(rect: Rect, col: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && col >= rect.x
        && col < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

/// Shared zero-`DIM` semantic style bundle for preview modal chrome.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PreviewStyles {
    pub supports_tonal: bool,
    pub scrim: Option<(Color, Color)>,
    pub bg: Color,
    pub surface: Style,
    pub border: Style,
    pub title: Style,
    pub accent: Style,
    pub accent_pill: Style,
    pub close_pill: Style,
    pub hovered_pill: Style,
    pub status: Style,
    pub muted: Style,
    pub error: Style,
}

impl PreviewStyles {
    pub(crate) fn from_semantic(semantic: &SemanticStyles) -> Self {
        let t = semantic.tokens();
        let supports_tonal = t.supports_tonal_surfaces();
        let bg = if supports_tonal {
            t.elevated_surface_bg()
        } else if t.no_color {
            Color::Reset
        } else if t.bg_elevated != Color::Reset {
            t.bg_elevated
        } else {
            t.bg_canvas
        };
        let pill_bg = if supports_tonal {
            t.pill_surface_bg()
        } else {
            bg
        };
        let surface = if t.no_color {
            Style::default()
        } else {
            Style::default().bg(bg).fg(t.fg_primary)
        };
        let border = if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.border_focus).bg(bg)
        };
        let title = if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else if supports_tonal {
            Style::default()
                .fg(t.fg_primary)
                .bg(bg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(t.accent)
                .bg(bg)
                .add_modifier(Modifier::BOLD)
        };
        let accent = if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.accent).bg(bg)
        };
        let accent_pill = if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(t.accent)
                .bg(pill_bg)
                .add_modifier(Modifier::BOLD)
        };
        let close_pill = if t.no_color {
            Style::default()
        } else {
            Style::default().fg(t.fg_secondary).bg(pill_bg)
        };
        let hovered_pill = semantic.brand_pill_style(true);
        let status = if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.accent_soft).bg(bg)
        };
        let muted = if t.no_color {
            Style::default()
        } else {
            Style::default().fg(t.fg_muted).bg(bg)
        };
        let error = if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.error).bg(bg)
        };
        Self {
            supports_tonal,
            scrim: t.scrim_colors(),
            bg,
            surface,
            border,
            title,
            accent,
            accent_pill,
            close_pill,
            hovered_pill,
            status,
            muted,
            error,
        }
    }
}

/// Dims `screen_area` with a modal backdrop scrim when tonal surfaces are active, clears `rect`
/// CJK-safely, renders a Modern TUI v2 borderless elevated modal card (`▎ Title` on tonal themes;
/// rounded border fallback on non-tonal), and returns the 1-cell inset inner [`Rect`].
pub(crate) fn render_modal_frame(
    buf: &mut Buffer,
    screen_area: Rect,
    rect: Rect,
    title: &str,
    title_budget: usize,
    styles: &PreviewStyles,
) -> Rect {
    if let Some((dim_fg, dim_bg)) = styles.scrim {
        let clipped = screen_area.intersection(buf.area);
        for py in clipped.y..clipped.bottom() {
            for px in clipped.x..clipped.right() {
                buf[(px, py)].set_fg(dim_fg).set_bg(dim_bg);
            }
        }
    }
    clear_box_area(buf, rect);
    if styles.supports_tonal {
        for py in rect.y..rect.bottom() {
            for px in rect.x..rect.right() {
                buf[(px, py)].set_symbol(" ").set_style(styles.surface);
            }
        }
        buf[(rect.x, rect.y)]
            .set_symbol("▎")
            .set_style(styles.accent);
        let trimmed = title.trim();
        if title_budget > 0 && !trimmed.is_empty() {
            let clipped = truncate_width(trimmed, title_budget);
            buf.set_stringn(
                rect.x.saturating_add(2),
                rect.y,
                &clipped,
                title_budget,
                styles.title,
            );
        }
        Rect::new(
            rect.x.saturating_add(1),
            rect.y.saturating_add(1),
            rect.width.saturating_sub(2),
            rect.height.saturating_sub(2),
        )
    } else {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .style(styles.surface)
            .title(Line::from(Span::styled(
                truncate_width(title, title_budget),
                styles.title,
            )))
            .border_style(styles.border);
        let inner = block.inner(rect);
        block.render(rect, buf);
        inner
    }
}

/// Renders a single-row clickable pill label at `rect` into `buf`.
pub(crate) fn render_pill(buf: &mut Buffer, rect: Rect, label: &str, style: Style) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    Paragraph::new(Span::styled(label, style)).render(rect, buf);
}
