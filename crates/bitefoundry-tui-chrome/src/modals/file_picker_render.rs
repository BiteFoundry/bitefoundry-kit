//! Rendering implementation for [`super::file_picker::FilePickerState`].

use bitefoundry_theme::SemanticStyles;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use unicode_width::UnicodeWidthStr;

use super::file_picker::{FilePickerMode, FilePickerState};
use super::{draw_modal_card, fill_selected_row, put_truncated, ModalStyles};
use crate::guard::centered_modal_rect;
use crate::text::selection_offset;

fn format_file_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * 1024 * 1024;
    if bytes >= GB {
        format!("{:.1} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} B")
    }
}

/// Renders a centered, CJK-safe file picker modal and returns its painted [`Rect`].
pub fn render_file_picker_modal(
    buf: &mut Buffer,
    area: Rect,
    state: &FilePickerState,
    semantic: &SemanticStyles,
) -> Rect {
    let area = area.intersection(buf.area);
    let rect = centered_modal_rect(area, 86, 22);
    if rect.width < 4 || rect.height < 3 {
        return Rect::ZERO;
    }
    let styles = ModalStyles::from_semantic(semantic);
    let title = match state.mode {
        FilePickerMode::Browse => "File Picker · Enter Open · Bksp Up · Esc Close",
        FilePickerMode::ZoxideJump => "zoxide Jump · Enter Jump · Esc Back",
    };
    let inner = draw_modal_card(buf, area, rect, title, &styles);
    if inner.width == 0 || inner.height < 2 {
        return rect;
    }
    let w = usize::from(inner.width);
    let (hdr, hst) = match state.mode {
        FilePickerMode::Browse => (
            format!(" Dir: {}", state.current_dir.display()),
            styles.accent,
        ),
        FilePickerMode::ZoxideJump => (format!(" zoxide > {}▏", state.zoxide_filter), styles.title),
    };
    put_truncated(buf, inner.x, inner.y, &hdr, w, hst);

    let list_y = if state.mode == FilePickerMode::Browse && inner.height >= 3 {
        let (txt, st) = if state.filter.is_empty() {
            (
                " Filter: (type to filter, z for zoxide)".to_string(),
                styles.muted,
            )
        } else {
            (format!(" Filter: {}▏", state.filter), styles.surface)
        };
        put_truncated(buf, inner.x, inner.y + 1, &txt, w, st);
        inner.y + 2
    } else {
        inner.y + 1
    };

    let has_status = state.status.is_some() && inner.bottom() > list_y + 1;
    let visible = usize::from(
        inner
            .bottom()
            .saturating_sub(u16::from(has_status))
            .saturating_sub(list_y),
    );
    if visible > 0 {
        render_picker_rows(buf, inner, list_y, visible, state, &styles);
    }
    if has_status {
        if let Some(ref msg) = state.status {
            let line = format!(" {msg}");
            put_truncated(buf, inner.x, inner.bottom() - 1, &line, w, styles.warning);
        }
    }
    rect
}

fn render_picker_rows(
    buf: &mut Buffer,
    inner: Rect,
    list_y: u16,
    visible: usize,
    state: &FilePickerState,
    styles: &ModalStyles,
) {
    let w = usize::from(inner.width);
    if state.mode == FilePickerMode::ZoxideJump {
        let dirs = state.filtered_zoxide_dirs();
        if dirs.is_empty() {
            put_truncated(
                buf,
                inner.x,
                list_y,
                " (no matching zoxide dirs)",
                w,
                styles.muted,
            );
            return;
        }
        let sel = state.zoxide_selected.min(dirs.len() - 1);
        let skip = selection_offset(sel, dirs.len(), visible, 0);
        let lead = if styles.supports_tonal {
            2usize
        } else {
            1usize
        };
        let text_x = inner.x.saturating_add(u16::try_from(lead).unwrap_or(1));
        for (row, (idx, dir)) in dirs.iter().enumerate().skip(skip).take(visible).enumerate() {
            let y = list_y.saturating_add(u16::try_from(row).unwrap_or(0));
            let st = if idx == sel {
                fill_selected_row(buf, inner.x, y, inner.width, styles);
                styles.selected
            } else {
                styles.surface
            };
            put_truncated(
                buf,
                text_x,
                y,
                &dir.display().to_string(),
                w.saturating_sub(lead),
                st,
            );
        }
        return;
    }

    let items = state.filtered_entries();
    if items.is_empty() {
        let msg = if state.filter.is_empty() {
            " (empty directory)"
        } else {
            " (no matching files)"
        };
        put_truncated(buf, inner.x, list_y, msg, w, styles.muted);
        return;
    }
    let sel = state.selected.min(items.len() - 1);
    let skip = selection_offset(sel, items.len(), visible, 0);
    let lead = if styles.supports_tonal {
        2usize
    } else {
        1usize
    };
    let text_x = inner.x.saturating_add(u16::try_from(lead).unwrap_or(1));
    for (row, (idx, e)) in items
        .iter()
        .enumerate()
        .skip(skip)
        .take(visible)
        .enumerate()
    {
        let y = list_y.saturating_add(u16::try_from(row).unwrap_or(0));
        let is_sel = idx == sel;
        let st = if is_sel {
            fill_selected_row(buf, inner.x, y, inner.width, styles);
            styles.selected
        } else if e.is_dir {
            styles.accent.add_modifier(Modifier::BOLD)
        } else {
            styles.surface
        };
        let right = e.size.map_or_else(|| "DIR".to_string(), format_file_size);
        let rw = UnicodeWidthStr::width(right.as_str()).max(6);
        let name = if e.is_dir && e.name != ".." {
            format!("{}/", e.name)
        } else {
            e.name.clone()
        };
        put_truncated(buf, text_x, y, &name, w.saturating_sub(rw + lead + 1), st);
        if w > rw + 1 {
            let rx = inner
                .right()
                .saturating_sub(u16::try_from(rw + 1).unwrap_or(0));
            let rst = if is_sel {
                styles.selected
            } else {
                styles.muted
            };
            buf.set_stringn(rx, y, format!("{right:>rw$}"), rw, rst);
        }
    }
}
