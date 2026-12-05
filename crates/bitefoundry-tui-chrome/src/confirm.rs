//! Intentional-friction confirmation modal for safe local vs. irreversible destructive actions.
//!
//! Implements the `Rainfrog` intentional-friction pattern:
//! - [`ConfirmFriction::Standard`] accepts `Enter`, `y`, or `Y` for safe local confirmations.
//! - [`ConfirmFriction::DestructiveUppercaseY`] requires uppercase `'Y'` (`Shift+Y`, or Korean
//!   `Shift+ㅛ` via [`normalize_ime_key`]) ONLY — `Enter` and lowercase `'y'` are safely ignored
//!   so muscle-memory keystrokes can never trigger irreversible remote mutations.

use bitefoundry_theme::SemanticStyles;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::frame::apply_backdrop_scrim;
use crate::guard::{centered_modal_rect, clear_box_area};
use crate::ime::{is_actionable_key, normalize_ime_key};
use crate::text::{truncate_width, wrap_plain_text};

/// Confirmation friction tier governing which keys confirm an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmFriction {
    /// Safe local confirmation (e.g., quit) — accepts `Enter` or `y`/`Y`.
    Standard,
    /// Irreversible remote mutation (send/delete/overwrite/force-write) —
    /// requires uppercase `'Y'` (`Shift+Y`) ONLY; `Enter` and lowercase `'y'` are rejected.
    DestructiveUppercaseY,
}

/// Result of handling a [`KeyEvent`] inside a confirmation modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmOutcome {
    /// The user satisfied the required confirmation friction.
    Confirmed,
    /// The user explicitly cancelled (`Esc`, `n`/`N`, or `Ctrl+C`).
    Cancelled,
    /// The key was not actionable or did not satisfy the confirmation friction.
    Ignored,
}

/// Specification for a confirmation modal with optional structured impact metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmSpec {
    pub title: String,
    pub summary: String,
    /// Structured impact metadata rows, e.g. `("Target", "#eng-release")`, `("Recipients", "42 members")`.
    pub blast_radius: Vec<(String, String)>,
    pub friction: ConfirmFriction,
}

impl ConfirmSpec {
    /// Creates a [`ConfirmFriction::Standard`] confirmation specification.
    #[must_use]
    pub fn standard(title: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            summary: summary.into(),
            blast_radius: Vec::new(),
            friction: ConfirmFriction::Standard,
        }
    }

    /// Creates a [`ConfirmFriction::DestructiveUppercaseY`] confirmation specification.
    #[must_use]
    pub fn destructive(title: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            summary: summary.into(),
            blast_radius: Vec::new(),
            friction: ConfirmFriction::DestructiveUppercaseY,
        }
    }

    /// Appends a `(key, value)` impact metadata row to `blast_radius`.
    #[must_use]
    pub fn with_blast_radius(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.blast_radius.push((key.into(), value.into()));
        self
    }

    /// Evaluates a single [`KeyEvent`] against this confirmation modal's friction rules.
    ///
    /// Automatically ignores [`KeyEventKind::Release`](ratatui::crossterm::event::KeyEventKind::Release)
    /// events and normalizes Korean 2-beolsik Hangul jamo via [`normalize_ime_key`] so
    /// `Shift+ㅛ` confirms [`ConfirmFriction::DestructiveUppercaseY`] while unshifted `ㅛ`
    /// is safely ignored.
    #[must_use]
    pub fn handle_key(&self, key: KeyEvent) -> ConfirmOutcome {
        if !is_actionable_key(key) {
            return ConfirmOutcome::Ignored;
        }
        let key = normalize_ime_key(key);
        let has_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let has_non_shift_mod = key.modifiers.intersects(
            KeyModifiers::CONTROL
                | KeyModifiers::ALT
                | KeyModifiers::SUPER
                | KeyModifiers::HYPER
                | KeyModifiers::META,
        );

        match key.code {
            KeyCode::Esc => return ConfirmOutcome::Cancelled,
            KeyCode::Char('c' | 'C') if has_ctrl => return ConfirmOutcome::Cancelled,
            KeyCode::Char('n' | 'N') if !has_non_shift_mod => return ConfirmOutcome::Cancelled,
            _ => {}
        }

        if has_non_shift_mod {
            return ConfirmOutcome::Ignored;
        }

        match self.friction {
            ConfirmFriction::Standard => match key.code {
                KeyCode::Enter | KeyCode::Char('y' | 'Y') => ConfirmOutcome::Confirmed,
                _ => ConfirmOutcome::Ignored,
            },
            ConfirmFriction::DestructiveUppercaseY => match key.code {
                KeyCode::Char('Y') => ConfirmOutcome::Confirmed,
                _ => ConfirmOutcome::Ignored,
            },
        }
    }
}

/// Rendered hit-test geometry for a confirmation modal and its footer action buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConfirmModalLayout {
    pub modal: Rect,
    pub ok_button: Rect,
    pub cancel_button: Rect,
}

/// Renders a centered, CJK-safe confirmation modal with rounded hairline borders, wrapped
/// summary copy, structured `blast_radius` key-value table, and friction-specific footer hint.
///
/// Returns the rendered modal [`Rect`] (or [`Rect::ZERO`] if `area` is smaller than `4x3`)
/// so callers can register mouse hit regions if desired. Call
/// [`render_confirm_modal_with_layout`] when you also need exact footer button rects.
pub fn render_confirm_modal(
    buf: &mut Buffer,
    area: Rect,
    spec: &ConfirmSpec,
    semantic: &SemanticStyles,
) -> Rect {
    render_confirm_modal_with_layout(buf, area, spec, semantic).modal
}

/// Renders a centered, CJK-safe confirmation modal and returns [`ConfirmModalLayout`]
/// containing the outer modal rect plus exact clickable `ok_button` and `cancel_button` rects
/// (all [`Rect::ZERO`] if `area` is smaller than `4x3`).
pub fn render_confirm_modal_with_layout(
    buf: &mut Buffer,
    area: Rect,
    spec: &ConfirmSpec,
    semantic: &SemanticStyles,
) -> ConfirmModalLayout {
    let area = area.intersection(buf.area);
    if area.width < 4 || area.height < 3 {
        return ConfirmModalLayout::default();
    }

    let t = semantic.tokens();
    let tonal = t.supports_tonal_surfaces();
    let (confirm_key, cancel_key, footer_plain) = match (spec.friction, tonal) {
        (ConfirmFriction::DestructiveUppercaseY, true) => {
            ("Shift+Y", "Esc/n", " Shift+Y Confirm   Esc/n Cancel ")
        }
        (ConfirmFriction::Standard, true) => {
            ("Enter/y", "Esc/n", " Enter/y Confirm   Esc/n Cancel ")
        }
        (ConfirmFriction::DestructiveUppercaseY, false) => {
            ("[Shift+Y]", "[Esc/n]", "[Shift+Y] Confirm   [Esc/n] Cancel")
        }
        (ConfirmFriction::Standard, false) => {
            ("[Enter/y]", "[Esc/n]", "[Enter/y] Confirm   [Esc/n] Cancel")
        }
    };

    let key_col_w = spec
        .blast_radius
        .iter()
        .map(|(k, _)| UnicodeWidthStr::width(k.as_str()))
        .max()
        .unwrap_or(0)
        .min(20);
    let max_blast_row_w = spec
        .blast_radius
        .iter()
        .map(|(_, v)| key_col_w + 2 + UnicodeWidthStr::width(v.as_str()))
        .max()
        .unwrap_or(0);
    let title_w = UnicodeWidthStr::width(spec.title.as_str());
    let footer_w = UnicodeWidthStr::width(footer_plain);
    let summary_ideal_w = UnicodeWidthStr::width(spec.summary.as_str()).clamp(36, 62);

    let desired_inner_w = summary_ideal_w
        .max(title_w + 4)
        .max(max_blast_row_w)
        .max(footer_w)
        .min(68);
    // Border (2) + horizontal inner padding (2)
    let desired_w = u16::try_from(desired_inner_w.saturating_add(4)).unwrap_or(u16::MAX);

    // Pre-wrap summary using the effective inner width of the centered modal.
    let tentative = centered_modal_rect(area, desired_w, area.height);
    let inner_w = usize::from(tentative.width.saturating_sub(4));
    let summary_lines = if inner_w == 0 || spec.summary.is_empty() {
        Vec::new()
    } else {
        wrap_plain_text(&spec.summary, inner_w)
    };

    let blast_rows = if spec.blast_radius.is_empty() {
        0usize
    } else {
        // 1 blank spacer row (when summary is non-empty) + metadata rows
        usize::from(!summary_lines.is_empty()) + spec.blast_radius.len()
    };
    // Borders (2) + top pad (1) + summary + blast + footer divider/spacer (1) + footer (1)
    let desired_h_usize = 2 + 1 + summary_lines.len() + blast_rows + 1 + 1;
    let desired_h = u16::try_from(desired_h_usize).unwrap_or(u16::MAX);

    let rect = centered_modal_rect(area, desired_w, desired_h);
    if rect.width < 4 || rect.height < 3 {
        return ConfirmModalLayout::default();
    }

    apply_backdrop_scrim(buf, area, t);
    clear_box_area(buf, rect);

    let surface_bg = if tonal {
        t.elevated_surface_bg()
    } else if t.no_color {
        Color::Reset
    } else if t.bg_elevated != Color::Reset {
        t.bg_elevated
    } else {
        t.bg_canvas
    };

    let surface_style = if t.no_color {
        Style::default()
    } else {
        Style::default().bg(surface_bg).fg(t.fg_primary)
    };

    // Paint uniform modal surface background.
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            buf[(x, y)].set_symbol(" ").set_style(surface_style);
        }
    }

    let pill_bg = if tonal {
        t.pill_surface_bg()
    } else {
        surface_bg
    };

    let (border_style, title_style, confirm_key_style, confirm_lbl_style, cancel_pill_bg) =
        match spec.friction {
            ConfirmFriction::DestructiveUppercaseY => {
                if t.no_color {
                    let bold = Style::default().add_modifier(Modifier::BOLD);
                    let rev = Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD);
                    (bold, bold, rev, Style::default(), Color::Reset)
                } else {
                    let tone = if t.error != Color::Reset {
                        t.error
                    } else {
                        t.warning
                    };
                    let border = Style::default().fg(tone).bg(surface_bg);
                    let title = Style::default()
                        .fg(tone)
                        .bg(surface_bg)
                        .add_modifier(Modifier::BOLD);
                    let ok_key = Style::default()
                        .fg(tone)
                        .bg(pill_bg)
                        .add_modifier(Modifier::BOLD);
                    let ok_lbl = Style::default().fg(t.fg_primary).bg(pill_bg);
                    (border, title, ok_key, ok_lbl, pill_bg)
                }
            }
            ConfirmFriction::Standard => {
                if t.no_color {
                    let bold = Style::default().add_modifier(Modifier::BOLD);
                    (bold, bold, bold, Style::default(), Color::Reset)
                } else {
                    let border = Style::default().fg(t.accent).bg(surface_bg);
                    let title = Style::default()
                        .fg(t.accent)
                        .bg(surface_bg)
                        .add_modifier(Modifier::BOLD);
                    let ok_key = Style::default()
                        .fg(t.accent)
                        .bg(pill_bg)
                        .add_modifier(Modifier::BOLD);
                    let ok_lbl = Style::default().fg(t.fg_primary).bg(pill_bg);
                    (border, title, ok_key, ok_lbl, pill_bg)
                }
            }
        };

    let body_style = if t.no_color {
        Style::default()
    } else {
        Style::default().fg(t.fg_primary).bg(surface_bg)
    };
    let label_style = if t.no_color {
        Style::default()
    } else {
        Style::default().fg(t.fg_muted).bg(surface_bg)
    };
    let value_style = body_style.add_modifier(Modifier::BOLD);
    let rule_style = if t.no_color {
        Style::default()
    } else {
        Style::default().fg(t.divider).bg(surface_bg)
    };
    let cancel_key_style = if t.no_color {
        semantic.keycap_style()
    } else if tonal {
        Style::default()
            .fg(t.fg_primary)
            .bg(cancel_pill_bg)
            .add_modifier(Modifier::BOLD)
    } else {
        semantic.keycap_style().bg(surface_bg)
    };
    let cancel_lbl_style = if t.no_color {
        Style::default()
    } else if tonal {
        Style::default().fg(t.fg_secondary).bg(cancel_pill_bg)
    } else {
        label_style
    };

    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.right() - 1;
    let y1 = rect.bottom() - 1;

    if tonal {
        buf[(x0, y0)].set_symbol("▎").set_style(border_style);
        let esc = "Esc";
        let esc_w = u16::try_from(esc.len()).unwrap_or(3);
        let max_title_w = usize::from(rect.width.saturating_sub(esc_w + 5));
        if max_title_w > 0 && !spec.title.is_empty() {
            let title = truncate_width(&spec.title, max_title_w);
            let tw = u16::try_from(UnicodeWidthStr::width(title.as_str())).unwrap_or(0);
            buf.set_stringn(
                x0.saturating_add(2),
                y0,
                &title,
                usize::from(tw),
                title_style,
            );
        }
        if rect.width > esc_w + 4 {
            let ex = rect.right().saturating_sub(esc_w + 2);
            buf.set_stringn(ex, y0, esc, usize::from(esc_w), label_style);
        }
    } else {
        // Draw rounded hairline border fallback on non-tonal terminals.
        buf[(x0, y0)].set_symbol("╭").set_style(border_style);
        buf[(x1, y0)].set_symbol("╮").set_style(border_style);
        buf[(x0, y1)].set_symbol("╰").set_style(border_style);
        buf[(x1, y1)].set_symbol("╯").set_style(border_style);
        for x in (x0 + 1)..x1 {
            buf[(x, y0)].set_symbol("─").set_style(border_style);
            buf[(x, y1)].set_symbol("─").set_style(border_style);
        }
        for y in (y0 + 1)..y1 {
            buf[(x0, y)].set_symbol("│").set_style(border_style);
            buf[(x1, y)].set_symbol("│").set_style(border_style);
        }

        // Embedded title on top border: `╭─ Title ───╮`
        let max_title_w = usize::from(rect.width.saturating_sub(6));
        if max_title_w > 0 && !spec.title.is_empty() {
            let title = truncate_width(&spec.title, max_title_w);
            let tw = u16::try_from(UnicodeWidthStr::width(title.as_str())).unwrap_or(0);
            let tx = x0.saturating_add(2);
            buf[(tx, y0)].set_symbol(" ").set_style(surface_style);
            buf.set_stringn(
                tx.saturating_add(1),
                y0,
                &title,
                usize::from(tw),
                title_style,
            );
            let after = tx.saturating_add(1).saturating_add(tw);
            if after < x1 {
                buf[(after, y0)].set_symbol(" ").set_style(surface_style);
            }
        }
    }

    let content_x = x0.saturating_add(2);
    let content_w = usize::from(rect.width.saturating_sub(4));
    if content_w == 0 || rect.height <= 2 {
        return ConfirmModalLayout {
            modal: rect,
            ok_button: Rect::ZERO,
            cancel_button: Rect::ZERO,
        };
    }

    let footer_y = y1.saturating_sub(1);
    let body_end_y = if rect.height >= 5 {
        footer_y.saturating_sub(1)
    } else {
        footer_y
    };

    // Start on y0 + 2 if we have room for a top breathing row, else y0 + 1.
    let mut cy = if rect.height >= 6 {
        y0.saturating_add(2)
    } else {
        y0.saturating_add(1)
    };

    // Summary lines
    let wrapped_summary = if spec.summary.is_empty() {
        Vec::new()
    } else {
        wrap_plain_text(&spec.summary, content_w)
    };
    for line in &wrapped_summary {
        if cy >= body_end_y {
            break;
        }
        let clipped = truncate_width(line, content_w);
        buf.set_stringn(content_x, cy, &clipped, content_w, body_style);
        cy = cy.saturating_add(1);
    }

    // Blast-radius key-value table
    if !spec.blast_radius.is_empty() && cy < body_end_y {
        if !wrapped_summary.is_empty() && cy.saturating_add(1) < body_end_y {
            cy = cy.saturating_add(1);
        }
        let effective_key_w = key_col_w.min(content_w / 2);
        for (k, v) in &spec.blast_radius {
            if cy >= body_end_y {
                break;
            }
            let k_clip = truncate_width(k, effective_key_w);
            buf.set_stringn(content_x, cy, &k_clip, effective_key_w, label_style);

            let val_offset = effective_key_w.saturating_add(2);
            if val_offset < content_w {
                let val_budget = content_w.saturating_sub(val_offset);
                let v_clip = truncate_width(v, val_budget);
                let vx = content_x.saturating_add(u16::try_from(val_offset).unwrap_or(0));
                buf.set_stringn(vx, cy, &v_clip, val_budget, value_style);
            }
            cy = cy.saturating_add(1);
        }
    }

    // Subtle hairline separator above footer when space allows.
    if rect.height >= 5 && footer_y > y0 + 1 {
        let sep_y = footer_y.saturating_sub(1);
        if sep_y >= cy {
            for x in (x0 + 1)..x1 {
                buf[(x, sep_y)].set_symbol("─").set_style(rule_style);
            }
        }
    }

    // Footer hint line + clickable button hit-test rects
    let mut ok_button = Rect::ZERO;
    let mut cancel_button = Rect::ZERO;
    if footer_y > y0 && footer_y < y1 {
        if content_w >= footer_w {
            let mut fx = content_x;
            let ok_start = fx;
            if tonal {
                buf.set_stringn(fx, footer_y, " ", 1, confirm_lbl_style);
                fx = fx.saturating_add(1);
            }
            let ck_w = u16::try_from(UnicodeWidthStr::width(confirm_key)).unwrap_or(0);
            buf.set_stringn(
                fx,
                footer_y,
                confirm_key,
                usize::from(ck_w),
                confirm_key_style,
            );
            fx = fx.saturating_add(ck_w);

            let confirm_lbl = if tonal { " Confirm " } else { " Confirm" };
            let confirm_lbl_w = u16::try_from(UnicodeWidthStr::width(confirm_lbl)).unwrap_or(0);
            buf.set_stringn(
                fx,
                footer_y,
                confirm_lbl,
                usize::from(confirm_lbl_w),
                confirm_lbl_style,
            );
            fx = fx.saturating_add(confirm_lbl_w);
            ok_button = Rect::new(ok_start, footer_y, fx.saturating_sub(ok_start), 1);

            let gap = if tonal { "  " } else { "   " };
            let gap_w = u16::try_from(UnicodeWidthStr::width(gap)).unwrap_or(0);
            buf.set_stringn(fx, footer_y, gap, usize::from(gap_w), surface_style);
            fx = fx.saturating_add(gap_w);

            let cancel_start = fx;
            if tonal {
                buf.set_stringn(fx, footer_y, " ", 1, cancel_lbl_style);
                fx = fx.saturating_add(1);
            }
            let esc_w = u16::try_from(UnicodeWidthStr::width(cancel_key)).unwrap_or(0);
            buf.set_stringn(
                fx,
                footer_y,
                cancel_key,
                usize::from(esc_w),
                cancel_key_style,
            );
            fx = fx.saturating_add(esc_w);

            let tail = if tonal { " Cancel " } else { " Cancel" };
            let tail_w = u16::try_from(UnicodeWidthStr::width(tail)).unwrap_or(0);
            buf.set_stringn(fx, footer_y, tail, usize::from(tail_w), cancel_lbl_style);
            fx = fx.saturating_add(tail_w);
            cancel_button = Rect::new(cancel_start, footer_y, fx.saturating_sub(cancel_start), 1);
        } else {
            let clipped = truncate_width(footer_plain, content_w);
            buf.set_stringn(content_x, footer_y, &clipped, content_w, confirm_key_style);
        }
    }

    ConfirmModalLayout {
        modal: rect,
        ok_button,
        cancel_button,
    }
}

#[cfg(test)]
mod tests {
    use bitefoundry_theme::{editorial_dark, editorial_light, no_color, SemanticStyles};
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyEventKind;
    use ratatui::Terminal;

    use super::*;

    fn buf_text(buf: &Buffer) -> String {
        let mut out = String::new();
        for y in buf.area.y..buf.area.bottom() {
            for x in buf.area.x..buf.area.right() {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn standard_confirm_accepts_enter_and_y_and_cancels_on_esc_n_ctrl_c() {
        let spec = ConfirmSpec::standard("Quit app", "Exit without saving?");

        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            ConfirmOutcome::Confirmed
        );
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
            ConfirmOutcome::Confirmed
        );
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT)),
            ConfirmOutcome::Confirmed
        );
        // Korean IME unshifted 'ㅛ' -> 'y' confirms standard modal
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::NONE)),
            ConfirmOutcome::Confirmed
        );

        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            ConfirmOutcome::Cancelled
        );
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)),
            ConfirmOutcome::Cancelled
        );
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT)),
            ConfirmOutcome::Cancelled
        );
        // Korean IME 'ㅜ' -> 'n' cancels
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('ㅜ'), KeyModifiers::NONE)),
            ConfirmOutcome::Cancelled
        );
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            ConfirmOutcome::Cancelled
        );

        // Release events are always ignored.
        assert_eq!(
            spec.handle_key(KeyEvent::new_with_kind(
                KeyCode::Enter,
                KeyModifiers::NONE,
                KeyEventKind::Release,
            )),
            ConfirmOutcome::Ignored
        );
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)),
            ConfirmOutcome::Ignored
        );
    }

    #[test]
    fn destructive_confirm_requires_uppercase_y_and_rejects_enter_and_lowercase_y() {
        let spec = ConfirmSpec::destructive(
            "Send Broadcast",
            "Publish release announcement to everyone in the channel.",
        )
        .with_blast_radius("Target", "#eng-release")
        .with_blast_radius("Recipients", "42 members");

        // Muscle-memory Enter and lowercase 'y' MUST be ignored!
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            ConfirmOutcome::Ignored
        );
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE)),
            ConfirmOutcome::Ignored
        );
        // Unshifted Korean 'ㅛ' -> 'y' MUST also be ignored!
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::NONE)),
            ConfirmOutcome::Ignored
        );
        // Ctrl+Y / Alt+Y must NOT confirm.
        assert_eq!(
            spec.handle_key(KeyEvent::new(
                KeyCode::Char('Y'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            )),
            ConfirmOutcome::Ignored
        );
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::ALT)),
            ConfirmOutcome::Ignored
        );

        // Shift+Y confirms!
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT)),
            ConfirmOutcome::Confirmed
        );
        // Uppercase 'Y' without explicit SHIFT flag (some terminals emit bare 'Y') confirms!
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::NONE)),
            ConfirmOutcome::Confirmed
        );
        // Korean Shift+ㅛ -> 'Y' confirms cleanly!
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('ㅛ'), KeyModifiers::SHIFT)),
            ConfirmOutcome::Confirmed
        );

        // Esc / n / Ctrl+C cancel; Release ignored.
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            ConfirmOutcome::Cancelled
        );
        assert_eq!(
            spec.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE)),
            ConfirmOutcome::Cancelled
        );
        assert_eq!(
            spec.handle_key(KeyEvent::new_with_kind(
                KeyCode::Char('Y'),
                KeyModifiers::SHIFT,
                KeyEventKind::Release,
            )),
            ConfirmOutcome::Ignored
        );
    }

    #[test]
    fn render_confirm_modal_displays_blast_radius_and_friction_hint_safely() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let semantic = SemanticStyles::new(editorial_light());
        let spec = ConfirmSpec::destructive(
            "Delete Channel Message",
            "This permanently removes the message for all participants.",
        )
        .with_blast_radius("Target", "#eng-release")
        .with_blast_radius("Recipients", "42 members");

        let mut modal_rect = Rect::ZERO;
        terminal
            .draw(|f| {
                // Paint wide CJK background text across the whole screen first.
                let area = f.area();
                let buf = f.buffer_mut();
                for y in 0..24 {
                    buf.set_string(
                        0,
                        y,
                        "한글배경텍스트가득채워진화면입니다테스트중",
                        Style::default(),
                    );
                }
                modal_rect = render_confirm_modal(buf, area, &spec, &semantic);
            })
            .unwrap();

        assert!(modal_rect.width >= 40);
        assert!(modal_rect.height >= 8);
        let rendered = buf_text(terminal.backend().buffer());
        assert!(
            rendered.contains("Delete Channel Message"),
            "rendered:\n{rendered}"
        );
        assert!(rendered.contains("#eng-release"), "rendered:\n{rendered}");
        assert!(rendered.contains("42 members"), "rendered:\n{rendered}");
        assert!(
            rendered.contains("Shift+Y Confirm"),
            "rendered:\n{rendered}"
        );
        assert!(rendered.contains("Esc/n Cancel"), "rendered:\n{rendered}");

        // Standard modal renders `Enter/y Confirm`.
        let std_spec = ConfirmSpec::standard("Quit", "Close workspace?");
        let dark = SemanticStyles::new(editorial_dark());
        let std_area = Rect::new(0, 0, 80, 20);
        let mut buf = Buffer::empty(std_area);
        let std_rect = render_confirm_modal(&mut buf, std_area, &std_spec, &dark);
        assert!(!std_rect.is_empty());
        let std_text = buf_text(&buf);
        assert!(
            std_text.contains("Enter/y Confirm"),
            "rendered:\n{std_text}"
        );

        // Tiny and zero terminals never panic (including no_color mode).
        let nc = SemanticStyles::new(no_color());
        for (w, h) in [(0, 0), (3, 2), (10, 4), (20, 6)] {
            let tiny_area = Rect::new(0, 0, w, h);
            let mut tiny = Buffer::empty(tiny_area);
            let _ = render_confirm_modal(&mut tiny, tiny_area, &spec, &nc);
        }
    }

    #[test]
    fn render_confirm_modal_with_layout_returns_exact_button_rects() {
        let semantic = SemanticStyles::new(editorial_light());
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        let spec = ConfirmSpec::destructive("Delete", "Permanently delete?")
            .with_blast_radius("Item", "report.pdf");

        let layout = render_confirm_modal_with_layout(&mut buf, area, &spec, &semantic);
        assert!(!layout.modal.is_empty());
        assert_eq!(layout.ok_button.height, 1);
        assert_eq!(layout.cancel_button.height, 1);
        assert_eq!(layout.ok_button.y, layout.cancel_button.y);
        assert!(layout.ok_button.right() < layout.cancel_button.left());
        assert!(layout.modal.union(layout.ok_button) == layout.modal);
        assert!(layout.modal.union(layout.cancel_button) == layout.modal);

        let ok_str: String = (layout.ok_button.left()..layout.ok_button.right())
            .map(|x| buf[(x, layout.ok_button.y)].symbol())
            .collect();
        let cancel_str: String = (layout.cancel_button.left()..layout.cancel_button.right())
            .map(|x| buf[(x, layout.cancel_button.y)].symbol())
            .collect();
        assert_eq!(ok_str, " Shift+Y Confirm ");
        assert_eq!(cancel_str, " Esc/n Cancel ");

        // Zero-sized area yields all-zero layout.
        let mut tiny = Buffer::empty(Rect::new(0, 0, 2, 2));
        assert_eq!(
            render_confirm_modal_with_layout(&mut tiny, Rect::new(0, 0, 2, 2), &spec, &semantic),
            ConfirmModalLayout::default()
        );
    }
}
