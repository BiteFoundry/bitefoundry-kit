//! Shared pixel-layer placement helpers, `CellDiffOption::Skip` buffer masking,
//! and elevated modal surface styling shared by HTML and Image preview modals.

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
    pub payload: Option<String>,
}

impl PixelLayerPlacement {
    /// Creates a new [`PixelLayerPlacement`] with an optional pre-encoded escape `payload`.
    #[must_use]
    pub fn new(
        cache_key: impl Into<String>,
        rect: Rect,
        protocol: TerminalImageProtocol,
        payload: Option<String>,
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
            self.payload.as_ref().map_or(0, String::len),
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
        let bg = if t.no_color {
            Color::Reset
        } else if t.bg_elevated != Color::Reset {
            t.bg_elevated
        } else {
            t.bg_canvas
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
                .bg(bg)
                .add_modifier(Modifier::BOLD)
        };
        let close_pill = if t.no_color {
            Style::default()
        } else {
            Style::default().fg(t.fg_primary).bg(bg)
        };
        let hovered_pill = semantic.editorial_selected_style();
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

/// Clears `rect` CJK-safely, renders a rounded bordered modal block with truncated `title`,
/// and returns the 1-cell inset inner [`Rect`].
pub(crate) fn render_modal_frame(
    buf: &mut Buffer,
    rect: Rect,
    title: &str,
    title_budget: usize,
    styles: &PreviewStyles,
) -> Rect {
    clear_box_area(buf, rect);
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

/// Renders a single-row clickable pill label at `rect` into `buf`.
pub(crate) fn render_pill(buf: &mut Buffer, rect: Rect, label: &str, style: Style) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    Paragraph::new(Span::styled(label, style)).render(rect, buf);
}
