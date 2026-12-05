//! Single-source-of-truth action registry and `which-key` leader-chord popup.
//!
//! Apps declare their keyboard actions once as a `&'static [ActionDescriptor<Id, Scope>]`
//! and derive scoped hint bars, grouped `? Help` overlays, Command Palette search results,
//! leader-key chord resolution, and docked `which-key` popups from the same table.

use std::time::{Duration, Instant};

use bitefoundry_theme::SemanticStyles;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthStr;

use crate::frame::{apply_backdrop_scrim, draw_frame_border};
use crate::guard::{centered_modal_rect, clear_box_area};
use crate::text::{truncate_width, truncate_width_ascii};

/// Default auto-dismiss timeout for pending leader chords (`which-key` popup).
pub const WHICH_KEY_TIMEOUT: Duration = Duration::from_secs(3);

/// Single-source-of-truth descriptor for a keyboard action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionDescriptor<Id: Copy + Eq, Scope: Copy + Eq + 'static> {
    pub id: Id,
    /// Display keycaps, e.g. `&["z"]`, `&["g", "d"]`, `&["Ctrl+D"]`.
    pub keys: &'static [&'static str],
    /// Optional leader prefix char (e.g. `Some('g')` for Go chords, `Some('y')` for Yank chords).
    pub leader: Option<char>,
    /// Follow-up chord char when `leader.is_some()` (e.g. `Some('d')` for `gd`, `Some('l')` for `yl`).
    pub chord: Option<char>,
    /// Human-readable label for Command Palette & `? Help` overlay.
    pub label: &'static str,
    /// Section heading for `? Help` overlay (e.g. `"Navigation"`, `"View"`, `"Actions"`).
    pub group: &'static str,
    /// Scopes where this action applies; empty slice `&[]` means global (all scopes).
    pub scopes: &'static [Scope],
    /// Lower number = higher priority in the responsive bottom hint bar.
    pub priority: u8,
    /// Short hint bar label (if `Some`, eligible for the bottom hint bar).
    pub hint_label: Option<&'static str>,
}

/// Immutable single-source-of-truth registry wrapping a static slice of [`ActionDescriptor`]s.
#[derive(Debug, Clone, Copy)]
pub struct ActionRegistry<Id: Copy + Eq + 'static, Scope: Copy + Eq + 'static> {
    actions: &'static [ActionDescriptor<Id, Scope>],
}

impl<Id: Copy + Eq + 'static, Scope: Copy + Eq + 'static> ActionRegistry<Id, Scope> {
    /// Creates a new [`ActionRegistry`] from a static action descriptor table.
    #[must_use]
    pub const fn new(actions: &'static [ActionDescriptor<Id, Scope>]) -> Self {
        Self { actions }
    }

    /// Returns all registered action descriptors in definition order.
    #[must_use]
    pub const fn all(&self) -> &'static [ActionDescriptor<Id, Scope>] {
        self.actions
    }

    /// Returns all actions active in `scope` (actions with empty `scopes` are global).
    #[must_use]
    pub fn for_scope(&self, scope: Scope) -> Vec<&'static ActionDescriptor<Id, Scope>> {
        self.actions
            .iter()
            .filter(|a| a.scopes.is_empty() || a.scopes.contains(&scope))
            .collect()
    }

    /// Returns responsive bottom-bar `(keycaps, hint_label)` pairs active in `scope`,
    /// sorted by `(priority, original_index)`.
    #[must_use]
    pub fn hint_items(&self, scope: Scope) -> Vec<(String, &'static str)> {
        let mut eligible: Vec<(
            u8,
            usize,
            &'static ActionDescriptor<Id, Scope>,
            &'static str,
        )> = self
            .actions
            .iter()
            .enumerate()
            .filter(|(_, a)| a.scopes.is_empty() || a.scopes.contains(&scope))
            .filter_map(|(idx, a)| a.hint_label.map(|lbl| (a.priority, idx, a, lbl)))
            .collect();
        eligible.sort_by_key(|(prio, idx, _, _)| (*prio, *idx));
        eligible
            .into_iter()
            .map(|(_, _, a, lbl)| (a.keys.join(" "), lbl))
            .collect()
    }

    /// Groups all registered actions by `group` name, preserving first-seen group order
    /// and within-group definition order (for `? Help` overlays and docs-sync checks).
    #[must_use]
    pub fn help_groups(&self) -> Vec<(&'static str, Vec<&'static ActionDescriptor<Id, Scope>>)> {
        let mut groups: Vec<(&'static str, Vec<&'static ActionDescriptor<Id, Scope>>)> = Vec::new();
        for action in self.actions {
            if let Some((_, list)) = groups.iter_mut().find(|(g, _)| *g == action.group) {
                list.push(action);
            } else {
                groups.push((action.group, vec![action]));
            }
        }
        groups
    }

    /// Filters scoped actions for the Command Palette using a case-insensitive substring
    /// match against `label`, `group`, and `keys`.
    #[must_use]
    pub fn palette_items(
        &self,
        scope: Scope,
        query: &str,
    ) -> Vec<&'static ActionDescriptor<Id, Scope>> {
        let needle = query.trim().to_ascii_lowercase();
        let scoped = self.for_scope(scope);
        if needle.is_empty() {
            return scoped;
        }
        scoped
            .into_iter()
            .filter(|a| {
                a.label.to_ascii_lowercase().contains(&needle)
                    || a.group.to_ascii_lowercase().contains(&needle)
                    || a.keys
                        .iter()
                        .any(|k| k.to_ascii_lowercase().contains(&needle))
                    || a.keys.join(" ").to_ascii_lowercase().contains(&needle)
                    || a.keys.concat().to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    /// Returns all leader-chord actions matching `leader` that are active in `scope`.
    #[must_use]
    pub fn leader_chords(
        &self,
        leader: char,
        scope: Scope,
    ) -> Vec<&'static ActionDescriptor<Id, Scope>> {
        self.for_scope(scope)
            .into_iter()
            .filter(|a| a.leader == Some(leader))
            .collect()
    }

    /// Resolves an exact `(leader, chord)` key sequence active in `scope` to its action `Id`.
    #[must_use]
    pub fn resolve_leader_chord(&self, leader: char, chord: char, scope: Scope) -> Option<Id> {
        self.for_scope(scope)
            .into_iter()
            .find(|a| a.leader == Some(leader) && a.chord == Some(chord))
            .map(|a| a.id)
    }

    /// Returns `true` when `ch` is a registered leader prefix for at least one action in `scope`.
    #[must_use]
    pub fn is_leader(&self, ch: char, scope: Scope) -> bool {
        self.actions
            .iter()
            .any(|a| a.leader == Some(ch) && (a.scopes.is_empty() || a.scopes.contains(&scope)))
    }
}

/// Active pending leader-key chord state with automatic expiry tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaderState {
    pub leader: char,
    pub started_at: Instant,
}

impl LeaderState {
    /// Starts tracking a pending `leader` press at `now`.
    #[must_use]
    pub const fn new(leader: char, now: Instant) -> Self {
        Self {
            leader,
            started_at: now,
        }
    }

    /// Returns `true` once `timeout` has elapsed since `started_at`.
    #[must_use]
    pub fn is_expired(&self, now: Instant, timeout: Duration) -> bool {
        now.saturating_duration_since(self.started_at) >= timeout
    }

    /// Returns the deadline [`Instant`] when this leader state expires (for event-loop wakeup).
    #[must_use]
    pub fn expiry(&self, timeout: Duration) -> Instant {
        self.started_at
            .checked_add(timeout)
            .unwrap_or(self.started_at)
    }
}

/// Single keycap/label entry displayed inside a `which-key` leader popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WhichKeyEntry<'a> {
    pub key: &'a str,
    pub label: &'a str,
}

/// Renders a compact bottom-right docked `which-key` leader popup card inside `area`.
///
/// Automatically switches to a two-column layout when `entries.len() > 5` and `area` has
/// sufficient width, clears its footprint with [`clear_box_area`] for CJK border safety,
/// and displays a rounded hairline border, title, highlighted keycaps, and `[Esc] Cancel`
/// footer hint. Returns the painted card [`Rect`] (or [`Rect::ZERO`] if `entries` is empty
/// or `area` is smaller than `4x3`).
pub fn render_which_key_popup(
    buf: &mut Buffer,
    area: Rect,
    title: &str,
    entries: &[WhichKeyEntry<'_>],
    semantic: &SemanticStyles,
) -> Rect {
    let area = area.intersection(buf.area);
    if area.width < 4 || area.height < 3 || entries.is_empty() {
        return Rect::ZERO;
    }

    let footer = "[Esc] Cancel";
    let footer_w = UnicodeWidthStr::width(footer);
    let title_w = UnicodeWidthStr::width(title);

    let key_w = entries
        .iter()
        .map(|e| UnicodeWidthStr::width(e.key))
        .max()
        .unwrap_or(1)
        .clamp(1, 10);
    let label_w = entries
        .iter()
        .map(|e| UnicodeWidthStr::width(e.label))
        .max()
        .unwrap_or(1)
        .min(28);
    let col_w = key_w + 2 + label_w;
    let col_gap = 3usize;

    let two_col_inner_w = col_w * 2 + col_gap;
    let use_two_cols = entries.len() > 5
        && usize::from(area.width) >= two_col_inner_w.saturating_add(6).min(56)
        && usize::from(area.width) >= 44;

    let cols = if use_two_cols { 2usize } else { 1usize };
    let rows = entries.len().div_ceil(cols);

    let grid_w = if cols == 2 { two_col_inner_w } else { col_w };
    let inner_w = grid_w.max(title_w + 2).max(footer_w);
    // Border (2) + horizontal padding (2)
    let card_w = u16::try_from(inner_w.saturating_add(4))
        .unwrap_or(u16::MAX)
        .min(area.width);
    // Top border (1) + entry rows + footer row (1) + bottom border (1)
    let card_h = u16::try_from(rows.saturating_add(3))
        .unwrap_or(u16::MAX)
        .min(area.height);

    if card_w < 4 || card_h < 3 {
        return Rect::ZERO;
    }

    // Bottom-right docking with 1-cell breathing margin when space permits.
    let margin_x: u16 = u16::from(area.width >= card_w.saturating_add(2));
    let margin_y: u16 = u16::from(area.height >= card_h.saturating_add(2));
    let x = area
        .right()
        .saturating_sub(card_w)
        .saturating_sub(margin_x)
        .max(area.x);
    let y = area
        .bottom()
        .saturating_sub(card_h)
        .saturating_sub(margin_y)
        .max(area.y);
    let rect = Rect::new(x, y, card_w, card_h);

    clear_box_area(buf, rect);

    let t = semantic.tokens();
    let tonal = t.supports_tonal_surfaces();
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
    for py in rect.y..rect.bottom() {
        for px in rect.x..rect.right() {
            buf[(px, py)].set_symbol(" ").set_style(surface_style);
        }
    }

    let border_style = if t.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.border_focus).bg(surface_bg)
    };
    let title_style = if t.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else if tonal {
        Style::default()
            .fg(t.fg_primary)
            .bg(surface_bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(t.accent)
            .bg(surface_bg)
            .add_modifier(Modifier::BOLD)
    };
    let keycap_style = if t.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(t.accent)
            .bg(surface_bg)
            .add_modifier(Modifier::BOLD)
    };
    let label_style = surface_style;
    let muted_style = if t.no_color {
        Style::default()
    } else {
        Style::default().fg(t.fg_muted).bg(surface_bg)
    };

    let x0 = rect.x;
    let y0 = rect.y;
    let x1 = rect.right() - 1;
    let y1 = rect.bottom() - 1;

    if tonal {
        buf[(x0, y0)].set_symbol("▎").set_style(keycap_style);
        let max_title_w = usize::from(rect.width.saturating_sub(4));
        if max_title_w > 0 && !title.is_empty() {
            let clipped = truncate_width(title, max_title_w);
            let tw = u16::try_from(UnicodeWidthStr::width(clipped.as_str())).unwrap_or(0);
            buf.set_stringn(
                x0.saturating_add(2),
                y0,
                &clipped,
                usize::from(tw),
                title_style,
            );
        }
    } else {
        // Rounded hairline border fallback on non-tonal terminals
        buf[(x0, y0)].set_symbol("╭").set_style(border_style);
        buf[(x1, y0)].set_symbol("╮").set_style(border_style);
        buf[(x0, y1)].set_symbol("╰").set_style(border_style);
        buf[(x1, y1)].set_symbol("╯").set_style(border_style);
        for px in (x0 + 1)..x1 {
            buf[(px, y0)].set_symbol("─").set_style(border_style);
            buf[(px, y1)].set_symbol("─").set_style(border_style);
        }
        for py in (y0 + 1)..y1 {
            buf[(x0, py)].set_symbol("│").set_style(border_style);
            buf[(x1, py)].set_symbol("│").set_style(border_style);
        }

        // Embedded title on top border
        let max_title_w = usize::from(rect.width.saturating_sub(6));
        if max_title_w > 0 && !title.is_empty() {
            let clipped = truncate_width(title, max_title_w);
            let tw = u16::try_from(UnicodeWidthStr::width(clipped.as_str())).unwrap_or(0);
            let tx = x0.saturating_add(2);
            buf[(tx, y0)].set_symbol(" ").set_style(surface_style);
            buf.set_stringn(
                tx.saturating_add(1),
                y0,
                &clipped,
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
    let footer_y = y1.saturating_sub(1);
    let visible_rows = usize::from(footer_y.saturating_sub(y0.saturating_add(1)));

    if content_w > 0 && visible_rows > 0 {
        let eff_col_w = if cols == 2 {
            content_w.saturating_sub(col_gap) / 2
        } else {
            content_w
        };
        let eff_key_w = key_w.min(eff_col_w.saturating_sub(2).max(1));

        for r in 0..visible_rows {
            let py = y0
                .saturating_add(1)
                .saturating_add(u16::try_from(r).unwrap_or(0));
            for c in 0..cols {
                let idx = c * rows + r;
                let Some(entry) = entries.get(idx) else {
                    continue;
                };
                let cx =
                    content_x.saturating_add(u16::try_from(c * (eff_col_w + col_gap)).unwrap_or(0));
                let k_clip = truncate_width(entry.key, eff_key_w);
                buf.set_stringn(cx, py, &k_clip, eff_key_w, keycap_style);

                let lbl_offset = eff_key_w.saturating_add(2);
                if lbl_offset < eff_col_w {
                    let lbl_budget = eff_col_w.saturating_sub(lbl_offset);
                    let lbl_clip = truncate_width(entry.label, lbl_budget);
                    let lx = cx.saturating_add(u16::try_from(lbl_offset).unwrap_or(0));
                    buf.set_stringn(lx, py, &lbl_clip, lbl_budget, label_style);
                }
            }
        }
    }

    // Footer hint (`Esc Cancel` on tonal, `[Esc] Cancel` on non-tonal)
    if content_w > 0 && footer_y > y0 && footer_y < y1 {
        let esc = if tonal { "Esc" } else { "[Esc]" };
        let footer_text = if tonal { "Esc Cancel" } else { footer };
        if content_w >= footer_w {
            let esc_w = u16::try_from(UnicodeWidthStr::width(esc)).unwrap_or(0);
            buf.set_stringn(content_x, footer_y, esc, usize::from(esc_w), keycap_style);
            buf.set_stringn(
                content_x.saturating_add(esc_w),
                footer_y,
                " Cancel",
                7,
                muted_style,
            );
        } else {
            let clipped = truncate_width(footer_text, content_w);
            buf.set_stringn(content_x, footer_y, &clipped, content_w, muted_style);
        }
    }

    rect
}

/// Renders a docked `which-key` leader popup directly from an [`ActionRegistry`] for `leader`
/// in `scope`. Returns `None` if no chords match or the target area is too small.
pub fn render_which_key_for_leader<Id: Copy + Eq + 'static, Scope: Copy + Eq + 'static>(
    buf: &mut Buffer,
    area: Rect,
    registry: &ActionRegistry<Id, Scope>,
    leader: char,
    scope: Scope,
    title: &str,
    semantic: &SemanticStyles,
) -> Option<Rect> {
    let chords = registry.leader_chords(leader, scope);
    if chords.is_empty() {
        return None;
    }
    let owned: Vec<(String, &'static str)> = chords
        .into_iter()
        .map(|a| {
            let key = a
                .chord
                .map(|ch| ch.to_string())
                .unwrap_or_else(|| a.keys.last().copied().unwrap_or("").to_string());
            (key, a.label)
        })
        .collect();
    let entries: Vec<WhichKeyEntry<'_>> = owned
        .iter()
        .map(|(k, lbl)| WhichKeyEntry {
            key: k.as_str(),
            label: lbl,
        })
        .collect();
    let rect = render_which_key_popup(buf, area, title, &entries, semantic);
    if rect.is_empty() {
        None
    } else {
        Some(rect)
    }
}

/// Configuration for rendering a grouped `? Help` modal from an [`ActionRegistry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelpModalConfig<'a> {
    pub title: &'a str,
    pub scroll: usize,
    pub two_column: bool,
    /// Use ASCII for the border and truncation markers.
    pub ascii: bool,
}

impl Default for HelpModalConfig<'_> {
    fn default() -> Self {
        Self {
            title: "Keyboard Shortcuts",
            scroll: 0,
            two_column: true,
            ascii: false,
        }
    }
}

enum HelpRow {
    Blank,
    Group(&'static str),
    Action { key: String, label: &'static str },
}

fn build_help_rows<Id: Copy + Eq + 'static, Scope: Copy + Eq + 'static>(
    groups: &[(&'static str, Vec<&'static ActionDescriptor<Id, Scope>>)],
) -> Vec<HelpRow> {
    let mut rows = Vec::new();
    for (g_idx, (title, actions)) in groups.iter().enumerate() {
        if g_idx > 0 {
            rows.push(HelpRow::Blank);
        }
        rows.push(HelpRow::Group(title));
        for action in actions {
            if action.keys.is_empty() {
                continue;
            }
            rows.push(HelpRow::Action {
                key: action.keys.join(" "),
                label: action.label,
            });
        }
    }
    rows
}

fn max_key_width(columns: &[Vec<HelpRow>]) -> usize {
    columns
        .iter()
        .flatten()
        .filter_map(|row| match row {
            HelpRow::Action { key, .. } => Some(UnicodeWidthStr::width(key.as_str())),
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

/// Renders a centered, CJK-safe grouped `? Help` keyboard-shortcuts modal directly from
/// [`ActionRegistry::help_groups`].
///
/// Clears its footprint via [`clear_box_area`], supports single- or two-column layouts and
/// vertical scrolling (`cfg.scroll`), and returns the rendered modal [`Rect`] (or [`Rect::ZERO`]
/// if `area` is smaller than `4x3`).
pub fn render_help_modal<Id: Copy + Eq + 'static, Scope: Copy + Eq + 'static>(
    buf: &mut Buffer,
    area: Rect,
    registry: &ActionRegistry<Id, Scope>,
    cfg: &HelpModalConfig<'_>,
    semantic: &SemanticStyles,
) -> Rect {
    let area = area.intersection(buf.area);
    if area.width < 4 || area.height < 3 {
        return Rect::ZERO;
    }

    let groups = registry.help_groups();
    let use_two_cols = cfg.two_column && groups.len() > 1 && area.width >= 100;
    let columns: Vec<Vec<HelpRow>> = if use_two_cols {
        let mid = groups.len().div_ceil(2);
        vec![
            build_help_rows(&groups[..mid]),
            build_help_rows(&groups[mid..]),
        ]
    } else {
        vec![build_help_rows(&groups)]
    };

    let max_col_rows = columns.iter().map(Vec::len).max().unwrap_or(1);
    let wide_width = area.width.saturating_sub(4).min(124);
    let desired_w = if use_two_cols { wide_width } else { 60 };
    // Top border (1) + content rows + footer (1) + bottom border (1) + top pad (1)
    let desired_h = u16::try_from(max_col_rows.saturating_add(4))
        .unwrap_or(u16::MAX)
        .min(26);
    let rect = centered_modal_rect(area, desired_w, desired_h);
    if rect.width < 4 || rect.height < 3 {
        return Rect::ZERO;
    }

    let t = semantic.tokens();
    let tonal = t.supports_tonal_surfaces() && !cfg.ascii;
    if tonal {
        apply_backdrop_scrim(buf, area, t);
    }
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
    for py in rect.y..rect.bottom() {
        for px in rect.x..rect.right() {
            buf[(px, py)].set_symbol(" ").set_style(surface_style);
        }
    }

    let border_style = if t.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(t.border_focus).bg(surface_bg)
    };
    let title_style = if t.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else if tonal {
        Style::default()
            .fg(t.fg_primary)
            .bg(surface_bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(t.accent)
            .bg(surface_bg)
            .add_modifier(Modifier::BOLD)
    };
    let group_style = if t.no_color {
        Style::default().add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(t.accent)
            .bg(surface_bg)
            .add_modifier(Modifier::BOLD)
    };
    let keycap_style = semantic.keycap_style().bg(surface_bg);
    let muted_style = if t.no_color {
        Style::default()
    } else {
        Style::default().fg(t.fg_muted).bg(surface_bg)
    };

    let (x0, y0) = (rect.x, rect.y);
    let (x1, y1) = (rect.right() - 1, rect.bottom() - 1);
    let truncate = |text: &str, width| truncate_width_ascii(text, width, cfg.ascii);

    if tonal {
        buf[(x0, y0)].set_symbol("▎").set_style(group_style);
        let esc = "Esc";
        let esc_w = u16::try_from(esc.len()).unwrap_or(3);
        let max_title_w = usize::from(rect.width.saturating_sub(esc_w + 5));
        if max_title_w > 0 && !cfg.title.is_empty() {
            let clipped = truncate(cfg.title, max_title_w);
            let tw = u16::try_from(UnicodeWidthStr::width(clipped.as_str())).unwrap_or(0);
            buf.set_stringn(
                x0.saturating_add(2),
                y0,
                &clipped,
                usize::from(tw),
                title_style,
            );
        }
        if rect.width > esc_w + 4 {
            let ex = rect.right().saturating_sub(esc_w + 2);
            buf.set_stringn(ex, y0, esc, usize::from(esc_w), muted_style);
        }
    } else {
        draw_frame_border(buf, rect, border_style, cfg.ascii);

        let max_title_w = usize::from(rect.width.saturating_sub(6));
        if max_title_w > 0 && !cfg.title.is_empty() {
            let clipped = truncate(cfg.title, max_title_w);
            let tw = u16::try_from(UnicodeWidthStr::width(clipped.as_str())).unwrap_or(0);
            let tx = x0.saturating_add(2);
            buf[(tx, y0)].set_symbol(" ").set_style(surface_style);
            buf.set_stringn(
                tx.saturating_add(1),
                y0,
                &clipped,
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
    let footer_y = y1.saturating_sub(1);
    let body_start_y = y0.saturating_add(1);
    let visible_rows = usize::from(footer_y.saturating_sub(body_start_y));

    if content_w > 0 && visible_rows > 0 {
        let col_gap = 3usize;
        let num_cols = columns.len();
        let col_w = if num_cols == 2 {
            content_w.saturating_sub(col_gap) / 2
        } else {
            content_w
        };
        let key_w = max_key_width(&columns).min(col_w / 3);
        let max_scroll = max_col_rows.saturating_sub(visible_rows);
        let scroll = cfg.scroll.min(max_scroll);

        for (c_idx, col_rows) in columns.iter().enumerate() {
            let cx =
                content_x.saturating_add(u16::try_from(c_idx * (col_w + col_gap)).unwrap_or(0));
            for (slot, row) in col_rows.iter().skip(scroll).take(visible_rows).enumerate() {
                let py = body_start_y.saturating_add(u16::try_from(slot).unwrap_or(0));
                match row {
                    HelpRow::Blank => {}
                    HelpRow::Group(name) => {
                        let clipped = truncate(name, col_w);
                        buf.set_stringn(cx, py, &clipped, col_w, group_style);
                    }
                    HelpRow::Action { key, label } => {
                        let k_clip = truncate(key, key_w);
                        buf.set_stringn(cx, py, &k_clip, key_w, keycap_style);
                        let desc_off = key_w.saturating_add(2);
                        if desc_off < col_w {
                            let desc_w = col_w.saturating_sub(desc_off);
                            let d_clip = truncate(label, desc_w);
                            let dx = cx.saturating_add(u16::try_from(desc_off).unwrap_or(0));
                            buf.set_stringn(dx, py, &d_clip, desc_w, surface_style);
                        }
                    }
                }
            }
        }
    }

    if content_w > 0 && footer_y > y0 && footer_y < y1 {
        let footer = match (max_col_rows > visible_rows, tonal) {
            (true, true) => "j/k Scroll · Esc Close",
            (false, true) => "Esc Close",
            (true, false) => "[j/k] Scroll   [Esc] Close",
            (false, false) => "[Esc] Close",
        };
        let clipped = truncate(footer, content_w);
        buf.set_stringn(content_x, footer_y, &clipped, content_w, muted_style);
    }

    rect
}

#[cfg(test)]
mod tests {
    use bitefoundry_theme::{editorial_dark, editorial_light, no_color, SemanticStyles};

    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Act {
        Quit,
        Zoom,
        GoTop,
        GoDocs,
        GoComments,
        GoActivity,
        GoFiles,
        GoSettings,
        YankLink,
        YankId,
        Reply,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Scope {
        Sidebar,
        Reader,
    }

    const ACTIONS: &[ActionDescriptor<Act, Scope>] = &[
        ActionDescriptor {
            id: Act::Quit,
            keys: &["q"],
            leader: None,
            chord: None,
            label: "Quit application",
            group: "General",
            scopes: &[],
            priority: 10,
            hint_label: Some("Quit"),
        },
        ActionDescriptor {
            id: Act::Zoom,
            keys: &["z"],
            leader: None,
            chord: None,
            label: "Toggle pane zoom",
            group: "View",
            scopes: &[Scope::Reader],
            priority: 2,
            hint_label: Some("Zoom"),
        },
        ActionDescriptor {
            id: Act::Reply,
            keys: &["r"],
            leader: None,
            chord: None,
            label: "Reply to thread",
            group: "Actions",
            scopes: &[Scope::Reader],
            priority: 5,
            hint_label: Some("Reply"),
        },
        ActionDescriptor {
            id: Act::GoTop,
            keys: &["g", "g"],
            leader: Some('g'),
            chord: Some('g'),
            label: "Jump to top",
            group: "Navigation",
            scopes: &[],
            priority: 20,
            hint_label: None,
        },
        ActionDescriptor {
            id: Act::GoDocs,
            keys: &["g", "d"],
            leader: Some('g'),
            chord: Some('d'),
            label: "Go to Docs",
            group: "Navigation",
            scopes: &[],
            priority: 21,
            hint_label: None,
        },
        ActionDescriptor {
            id: Act::GoComments,
            keys: &["g", "c"],
            leader: Some('g'),
            chord: Some('c'),
            label: "Go to Comments",
            group: "Navigation",
            scopes: &[Scope::Reader],
            priority: 22,
            hint_label: None,
        },
        ActionDescriptor {
            id: Act::GoActivity,
            keys: &["g", "a"],
            leader: Some('g'),
            chord: Some('a'),
            label: "Go to Activity",
            group: "Navigation",
            scopes: &[],
            priority: 23,
            hint_label: None,
        },
        ActionDescriptor {
            id: Act::GoFiles,
            keys: &["g", "f"],
            leader: Some('g'),
            chord: Some('f'),
            label: "Go to Files",
            group: "Navigation",
            scopes: &[],
            priority: 24,
            hint_label: None,
        },
        ActionDescriptor {
            id: Act::GoSettings,
            keys: &["g", "s"],
            leader: Some('g'),
            chord: Some('s'),
            label: "Go to Settings",
            group: "Navigation",
            scopes: &[],
            priority: 25,
            hint_label: None,
        },
        ActionDescriptor {
            id: Act::YankLink,
            keys: &["y", "l"],
            leader: Some('y'),
            chord: Some('l'),
            label: "Copy deep link",
            group: "Actions",
            scopes: &[Scope::Reader],
            priority: 30,
            hint_label: None,
        },
        ActionDescriptor {
            id: Act::YankId,
            keys: &["y", "i"],
            leader: Some('y'),
            chord: Some('i'),
            label: "Copy resource ID",
            group: "Actions",
            scopes: &[],
            priority: 31,
            hint_label: None,
        },
    ];

    const REGISTRY: ActionRegistry<Act, Scope> = ActionRegistry::new(ACTIONS);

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
    fn registry_scope_hints_groups_palette_and_leader_resolution() {
        assert_eq!(REGISTRY.all().len(), ACTIONS.len());

        // Scope filtering: Reader sees global + Reader actions; Sidebar excludes Reader-only.
        let reader_ids: Vec<Act> = REGISTRY
            .for_scope(Scope::Reader)
            .iter()
            .map(|a| a.id)
            .collect();
        assert!(reader_ids.contains(&Act::Quit));
        assert!(reader_ids.contains(&Act::Zoom));
        assert!(reader_ids.contains(&Act::YankLink));

        let sidebar_ids: Vec<Act> = REGISTRY
            .for_scope(Scope::Sidebar)
            .iter()
            .map(|a| a.id)
            .collect();
        assert!(sidebar_ids.contains(&Act::Quit));
        assert!(!sidebar_ids.contains(&Act::Zoom));
        assert!(!sidebar_ids.contains(&Act::YankLink));

        // Priority-sorted bottom hint items
        assert_eq!(
            REGISTRY.hint_items(Scope::Reader),
            vec![
                ("z".to_string(), "Zoom"),
                ("r".to_string(), "Reply"),
                ("q".to_string(), "Quit"),
            ]
        );
        assert_eq!(
            REGISTRY.hint_items(Scope::Sidebar),
            vec![("q".to_string(), "Quit")]
        );

        // Help groups preserve first-seen order: General, View, Actions, Navigation
        let groups = REGISTRY.help_groups();
        let group_names: Vec<&str> = groups.iter().map(|(g, _)| *g).collect();
        assert_eq!(
            group_names,
            vec!["General", "View", "Actions", "Navigation"]
        );
        assert_eq!(groups[2].1.len(), 3); // Reply, YankLink, YankId

        // Palette search matches label, group, and keycaps (case-insensitive)
        let by_label = REGISTRY.palette_items(Scope::Reader, "ZOOM");
        assert_eq!(by_label.len(), 1);
        assert_eq!(by_label[0].id, Act::Zoom);

        let by_chord = REGISTRY.palette_items(Scope::Reader, "gd");
        assert_eq!(by_chord.len(), 1);
        assert_eq!(by_chord[0].id, Act::GoDocs);

        let by_group = REGISTRY.palette_items(Scope::Sidebar, "actions");
        assert_eq!(by_group.len(), 1);
        assert_eq!(by_group[0].id, Act::YankId);

        // Leader detection & chord resolution
        assert!(REGISTRY.is_leader('g', Scope::Reader));
        assert!(REGISTRY.is_leader('y', Scope::Sidebar));
        assert!(!REGISTRY.is_leader('x', Scope::Reader));

        assert_eq!(
            REGISTRY.resolve_leader_chord('g', 'd', Scope::Reader),
            Some(Act::GoDocs)
        );
        assert_eq!(
            REGISTRY.resolve_leader_chord('g', 'c', Scope::Sidebar),
            None
        );
        assert_eq!(
            REGISTRY.resolve_leader_chord('y', 'l', Scope::Reader),
            Some(Act::YankLink)
        );
        assert_eq!(
            REGISTRY.resolve_leader_chord('y', 'l', Scope::Sidebar),
            None
        );
    }

    #[test]
    fn leader_state_tracks_expiry_cleanly() {
        let start = Instant::now();
        let state = LeaderState::new('g', start);
        assert_eq!(state.leader, 'g');
        assert!(!state.is_expired(start, WHICH_KEY_TIMEOUT));
        assert!(!state.is_expired(start + Duration::from_secs(2), WHICH_KEY_TIMEOUT));
        assert!(state.is_expired(start + WHICH_KEY_TIMEOUT, WHICH_KEY_TIMEOUT));
        assert_eq!(state.expiry(WHICH_KEY_TIMEOUT), start + WHICH_KEY_TIMEOUT);
    }

    #[test]
    fn which_key_popup_renders_multi_column_and_narrow_layouts_cleanly() {
        let semantic = SemanticStyles::new(editorial_light());

        // Wide area + >5 entries triggers 2-column layout docked bottom-right.
        let wide_area = Rect::new(0, 0, 100, 24);
        let mut wide = Buffer::empty(wide_area);
        let rect = render_which_key_for_leader(
            &mut wide,
            wide_area,
            &REGISTRY,
            'g',
            Scope::Reader,
            "g · Go",
            &semantic,
        )
        .unwrap();
        // 6 entries -> 3 rows in 2 columns -> height = 3 + 3 = 6.
        assert_eq!(rect.height, 6);
        assert!(rect.right() <= wide.area.right());
        assert!(rect.bottom() <= wide.area.bottom());
        let text = buf_text(&wide);
        assert!(text.contains("g · Go"), "text:\n{text}");
        assert!(text.contains("Jump to top"), "text:\n{text}");
        assert!(text.contains("Go to Settings"), "text:\n{text}");
        assert!(text.contains("Esc Cancel"), "text:\n{text}");

        // Narrow area falls back to single column without panicking.
        let dark = SemanticStyles::new(editorial_dark());
        let narrow_area = Rect::new(0, 0, 32, 12);
        let mut narrow = Buffer::empty(narrow_area);
        let nrect = render_which_key_for_leader(
            &mut narrow,
            narrow_area,
            &REGISTRY,
            'y',
            Scope::Reader,
            "y · Yank",
            &dark,
        )
        .unwrap();
        assert!(nrect.width <= 32);
        assert!(nrect.height <= 12);
        let ntext = buf_text(&narrow);
        assert!(ntext.contains("y · Yank"), "text:\n{ntext}");
        assert!(ntext.contains("Copy deep link"), "text:\n{ntext}");

        // Unknown leader returns None.
        assert_eq!(
            render_which_key_for_leader(
                &mut narrow,
                narrow_area,
                &REGISTRY,
                '?',
                Scope::Reader,
                "none",
                &dark,
            ),
            None
        );

        // Tiny / zero areas never panic.
        let nc = SemanticStyles::new(no_color());
        for (w, h) in [(0, 0), (3, 2), (10, 4)] {
            let tiny_area = Rect::new(0, 0, w, h);
            let mut tiny = Buffer::empty(tiny_area);
            let _ = render_which_key_for_leader(
                &mut tiny,
                tiny_area,
                &REGISTRY,
                'g',
                Scope::Reader,
                "g · Go",
                &nc,
            );
        }
    }

    #[test]
    fn help_modal_keeps_long_descriptions_at_sixty_and_one_twenty_columns() {
        use ratatui::{backend::TestBackend, Terminal};

        const FIRST: &str = "Open the selected item in a new tab now!";
        const SECOND: &str = "Toggle the expanded documentation panel";
        const ACTIONS_WITH_LONG_LABELS: &[ActionDescriptor<Act, Scope>] = &[
            ActionDescriptor {
                label: FIRST,
                keys: &["Ctrl+O"],
                ..ACTIONS[0]
            },
            ActionDescriptor {
                label: SECOND,
                group: "View",
                ..ACTIONS[1]
            },
        ];
        let registry = ActionRegistry::new(ACTIONS_WITH_LONG_LABELS);
        let semantic = SemanticStyles::new(editorial_light());
        let cfg = HelpModalConfig::default();
        for (width, height, two_columns) in [(60, 20, false), (120, 40, true)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| {
                    let area = frame.area();
                    render_help_modal(frame.buffer_mut(), area, &registry, &cfg, &semantic);
                })
                .unwrap();
            let text = buf_text(terminal.backend().buffer());
            assert!(
                text.contains(FIRST) && text.contains(SECOND),
                "{width} columns:\n{text}"
            );
            assert_eq!(
                text.lines()
                    .any(|row| row.contains(FIRST) && row.contains(SECOND)),
                two_columns
            );
        }
    }

    #[test]
    fn render_help_modal_renders_groups_two_columns_and_scrolls_safely() {
        let semantic = SemanticStyles::new(editorial_light());
        let area = Rect::new(0, 0, 100, 24);
        let mut buf = Buffer::empty(area);
        let cfg = HelpModalConfig {
            title: "Workspace Help",
            ..Default::default()
        };
        let rect = render_help_modal(&mut buf, area, &REGISTRY, &cfg, &semantic);
        assert!(!rect.is_empty());
        let text = buf_text(&buf);
        assert!(text.contains("Workspace Help"), "text:\n{text}");
        assert!(text.contains("General"), "text:\n{text}");
        assert!(text.contains("Navigation"), "text:\n{text}");
        assert!(text.contains("Quit application"), "text:\n{text}");
        assert!(text.contains("Esc Close"), "text:\n{text}");

        // Single-column + scroll in short viewport renders cleanly with scroll hint.
        let short_area = Rect::new(0, 0, 50, 9);
        let mut short_buf = Buffer::empty(short_area);
        let scroll_cfg = HelpModalConfig {
            title: "Help",
            scroll: 3,
            two_column: false,
            ..Default::default()
        };
        let srect = render_help_modal(
            &mut short_buf,
            short_area,
            &REGISTRY,
            &scroll_cfg,
            &semantic,
        );
        assert!(!srect.is_empty());
        let stext = buf_text(&short_buf);
        assert!(stext.contains("j/k Scroll"), "text:\n{stext}");

        // Zero-sized area returns Rect::ZERO safely.
        let mut zero = Buffer::empty(Rect::new(0, 0, 2, 2));
        assert_eq!(
            render_help_modal(&mut zero, Rect::new(0, 0, 2, 2), &REGISTRY, &cfg, &semantic),
            Rect::ZERO
        );
    }
}
