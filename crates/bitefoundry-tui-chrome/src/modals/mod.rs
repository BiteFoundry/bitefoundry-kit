//! Reusable, zero-`tokio`, CJK-safe modal widgets built on [`bitefoundry_theme::SemanticStyles`].
//!
//! - [`file_picker`]: Local directory browser with `..`/Backspace parent traversal,
//!   type-to-filter, and optional `zoxide query -l` quick-jump mode.
//! - [`palette`]: Generic fuzzy/substring-filtered command & omni-switcher palette.
//! - [`menu`]: Cursor-anchored popup context menu clamped to the terminal viewport.
//! - [`path_input`]: File path (+ optional caption) modal with `~` home expansion and validation.
//! - [`list_modal`]: Selectable list/toggle modal powering link pickers and settings drawers.

#[forbid(unsafe_code)]
pub mod file_picker;
#[forbid(unsafe_code)]
mod file_picker_render;
#[forbid(unsafe_code)]
pub mod list_modal;
#[forbid(unsafe_code)]
pub mod menu;
#[forbid(unsafe_code)]
pub mod palette;
#[forbid(unsafe_code)]
pub mod path_input;

pub use file_picker::{
    parse_zoxide_output, render_file_picker_modal, FilePickerEntry, FilePickerMode,
    FilePickerOutcome, FilePickerState,
};
pub use list_modal::{render_list_modal, ListModalItem, ListModalOutcome, ListModalState};
pub use menu::{
    anchored_popup_rect, render_context_menu, ContextMenuItem, ContextMenuOutcome, ContextMenuState,
};
pub use palette::{
    fuzzy_matches, render_palette_modal, PaletteEntry, PaletteOutcome, PaletteState,
};
pub use path_input::{
    expand_path_against, expand_path_with_home, render_path_input_modal, PathInputOutcome,
    PathInputState,
};

use bitefoundry_theme::SemanticStyles;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::guard::clear_box_area;
use crate::text::truncate_width;

/// Shared zero-`DIM` semantic style bundle for modal surfaces.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ModalStyles {
    pub supports_tonal: bool,
    pub scrim: Option<(Color, Color)>,
    pub surface: Style,
    pub border: Style,
    pub title: Style,
    pub accent: Style,
    pub accent_rail: Style,
    pub muted: Style,
    pub selected: Style,
    pub warning: Style,
    pub error: Style,
}

impl ModalStyles {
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
        let accent_rail = semantic.accent_rail_style();
        let muted = if t.no_color {
            Style::default()
        } else {
            Style::default().fg(t.fg_muted).bg(bg)
        };
        let selected = semantic.editorial_selected_style();
        let warning = if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.warning).bg(bg)
        };
        let error = if t.no_color {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(t.error).bg(bg)
        };
        Self {
            supports_tonal,
            scrim: t.scrim_colors(),
            surface,
            border,
            title,
            accent,
            accent_rail,
            muted,
            selected,
            warning,
            error,
        }
    }
}

/// Dims `screen_area` with a modal backdrop scrim when tonal surfaces are active, then paints
/// the modal shell via [`draw_modal_shell`].
pub(crate) fn draw_modal_card(
    buf: &mut Buffer,
    screen_area: Rect,
    rect: Rect,
    title: &str,
    styles: &ModalStyles,
) -> Rect {
    if let Some((dim_fg, dim_bg)) = styles.scrim {
        let clipped = screen_area.intersection(buf.area);
        for py in clipped.y..clipped.bottom() {
            for px in clipped.x..clipped.right() {
                buf[(px, py)].set_fg(dim_fg).set_bg(dim_bg);
            }
        }
    }
    draw_modal_shell(buf, rect, title, styles)
}

/// Clears `rect` CJK-safely, fills the elevated modal surface, paints a Modern TUI v2
/// borderless elevated header (`▎ Title ... Esc` on tonal themes; rounded hairline border
/// fallback on monochrome/`ansi16`/`default`), and returns the 1-cell inset inner [`Rect`].
pub(crate) fn draw_modal_shell(
    buf: &mut Buffer,
    rect: Rect,
    title: &str,
    styles: &ModalStyles,
) -> Rect {
    if rect.width < 4 || rect.height < 3 {
        return Rect::ZERO;
    }
    clear_box_area(buf, rect);
    for py in rect.y..rect.bottom() {
        for px in rect.x..rect.right() {
            buf[(px, py)].set_symbol(" ").set_style(styles.surface);
        }
    }

    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.right() - 1;
    let y1 = rect.bottom() - 1;

    if styles.supports_tonal {
        buf[(x0, y0)].set_symbol("▎").set_style(styles.accent);
        let esc = "Esc";
        let esc_w = u16::try_from(esc.len()).unwrap_or(3);
        let max_title_w = usize::from(rect.width.saturating_sub(esc_w + 5));
        if max_title_w > 0 && !title.is_empty() {
            let clipped = truncate_width(title, max_title_w);
            let tw = u16::try_from(UnicodeWidthStr::width(clipped.as_str())).unwrap_or(0);
            buf.set_stringn(
                x0.saturating_add(2),
                y0,
                &clipped,
                usize::from(tw),
                styles.title,
            );
        }
        if rect.width > esc_w + 4 {
            let ex = rect.right().saturating_sub(esc_w + 2);
            buf.set_stringn(ex, y0, esc, usize::from(esc_w), styles.muted);
        }
    } else {
        buf[(x0, y0)].set_symbol("╭").set_style(styles.border);
        buf[(x1, y0)].set_symbol("╮").set_style(styles.border);
        buf[(x0, y1)].set_symbol("╰").set_style(styles.border);
        buf[(x1, y1)].set_symbol("╯").set_style(styles.border);
        for px in (x0 + 1)..x1 {
            buf[(px, y0)].set_symbol("─").set_style(styles.border);
            buf[(px, y1)].set_symbol("─").set_style(styles.border);
        }
        for py in (y0 + 1)..y1 {
            buf[(x0, py)].set_symbol("│").set_style(styles.border);
            buf[(x1, py)].set_symbol("│").set_style(styles.border);
        }

        let max_title_w = usize::from(rect.width.saturating_sub(6));
        if max_title_w > 0 && !title.is_empty() {
            let clipped = truncate_width(title, max_title_w);
            let tw = u16::try_from(UnicodeWidthStr::width(clipped.as_str())).unwrap_or(0);
            let tx = x0.saturating_add(2);
            buf[(tx, y0)].set_symbol(" ").set_style(styles.surface);
            buf.set_stringn(
                tx.saturating_add(1),
                y0,
                &clipped,
                usize::from(tw),
                styles.title,
            );
            let after = tx.saturating_add(1).saturating_add(tw);
            if after < x1 {
                buf[(after, y0)].set_symbol(" ").set_style(styles.surface);
            }
        }
    }

    Rect::new(x0 + 1, y0 + 1, rect.width - 2, rect.height - 2)
}

/// Fills a single horizontal row inside a modal with `style` (for full-width selection bars).
pub(crate) fn fill_row(buf: &mut Buffer, x: u16, y: u16, width: u16, style: Style) {
    let right = x.saturating_add(width).min(buf.area.right());
    if y < buf.area.y || y >= buf.area.bottom() {
        return;
    }
    for px in x.max(buf.area.x)..right {
        buf[(px, y)].set_symbol(" ").set_style(style);
    }
}

/// Paints a selected modal row with full-width highlight and a left `▎` accent rail on tonal themes.
pub(crate) fn fill_selected_row(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    width: u16,
    styles: &ModalStyles,
) {
    fill_row(buf, x, y, width, styles.selected);
    if styles.supports_tonal
        && width > 0
        && x >= buf.area.x
        && x < buf.area.right()
        && y >= buf.area.y
        && y < buf.area.bottom()
    {
        buf[(x, y)].set_symbol("▎").set_style(styles.accent_rail);
    }
}

/// Truncates `text` to display width `max_width` and writes it at `(x, y)` with `style`.
pub(crate) fn put_truncated(
    buf: &mut Buffer,
    x: u16,
    y: u16,
    text: &str,
    max_width: usize,
    style: Style,
) {
    if max_width == 0 {
        return;
    }
    let clipped = truncate_width(text, max_width);
    buf.set_stringn(x, y, clipped, max_width, style);
}

/// Wraps a list selection index up or down within `0..len`.
pub(crate) fn step_wrap(current: usize, len: usize, down: bool) -> usize {
    if len == 0 {
        0
    } else if down {
        (current.min(len - 1) + 1) % len
    } else {
        (current.min(len - 1) + len - 1) % len
    }
}
