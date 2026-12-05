//! Buffer-based universal drag text selection, scroll-aware offscreen snapshot capture,
//! persistent highlight overlay, and OSC 52 clipboard encoding.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use ratatui_core::buffer::Buffer;
use ratatui_core::layout::{Position, Rect};
use ratatui_core::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

/// Minimum Manhattan drag distance (in cells) before a mouse press transitions into
/// active text selection, preventing normal clicks from triggering selection.
pub const DRAG_ACTIVATION_THRESHOLD: u16 = 2;

/// State machine for pane-clamped, scroll-aware mouse drag text selection.
///
/// Releasing the mouse button after an active drag transitions into [`Self::Selected`]
/// (keeping the highlight anchored to document lines) rather than clearing immediately.
/// Callers copy via [`Self::selected_text`] on explicit user copy (`Ctrl+C` / `y`) and
/// clear via [`Self::clear`] (on `Esc`, navigation, or a new click).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DragSelectionState {
    /// No mouse drag or selection active.
    #[default]
    Idle,
    /// Left button pressed inside `pane`; waiting for movement >= 2 cells (or scroll) to activate.
    Pending {
        /// Bounding pane rectangle that clamps the selection.
        pane: Rect,
        /// Initial press column relative to `pane.x`.
        anchor_col: u16,
        /// Initial press logical row (`scroll_offset + (y - pane.y)`).
        anchor_row: usize,
        /// Initial clamped screen position for drag-threshold distance calculation.
        screen_anchor: Position,
        /// Scroll offset when `Pending` was entered.
        last_scroll_offset: usize,
        /// Snapshot of the anchor row captured while the button is held.
        lines: BTreeMap<usize, Vec<String>>,
    },
    /// Actively selecting text from `(anchor_row, anchor_col)` to `(cursor_row, cursor_col)`.
    Active {
        /// Bounding pane rectangle that clamps the selection.
        pane: Rect,
        /// Initial press column relative to `pane.x`.
        anchor_col: u16,
        /// Initial press logical row.
        anchor_row: usize,
        /// Current cursor column relative to `pane.x`.
        cursor_col: u16,
        /// Current cursor logical row.
        cursor_row: usize,
        /// Last clamped screen pointer position (used to track wheel scrolls while dragging).
        last_screen_pos: Position,
        /// Last observed scroll offset of `pane`.
        last_scroll_offset: usize,
        /// Snapshot of every logical line that passed through the viewport during selection.
        lines: BTreeMap<usize, Vec<String>>,
    },
    /// Committed selection kept highlighted after mouse release until cleared or copied.
    Selected {
        /// Bounding pane rectangle that clamps the selection.
        pane: Rect,
        /// Anchor column relative to `pane.x`.
        anchor_col: u16,
        /// Anchor logical row.
        anchor_row: usize,
        /// End cursor column relative to `pane.x`.
        cursor_col: u16,
        /// End cursor logical row.
        cursor_row: usize,
        /// Snapshot of every logical line covered by the selection.
        lines: BTreeMap<usize, Vec<String>>,
    },
}

impl DragSelectionState {
    /// Records a left-button press inside `pane` at `scroll_offset = 0`.
    pub fn on_down(&mut self, pane: Rect, pos: Position) {
        self.on_down_at(pane, pos, 0);
    }

    /// Records a left-button press inside `pane` at the given logical `scroll_offset`.
    ///
    /// Replaces any existing [`Self::Selected`] state (so clicking anywhere clears a fixed
    /// selection). Empty panes (`width == 0 || height == 0`) reset to [`Self::Idle`].
    pub fn on_down_at(&mut self, pane: Rect, pos: Position, scroll_offset: usize) {
        if pane.width == 0 || pane.height == 0 {
            *self = Self::Idle;
            return;
        }
        let clamped = clamp_to_rect(pos, pane);
        *self = Self::Pending {
            pane,
            anchor_col: clamped.x.saturating_sub(pane.x),
            anchor_row: scroll_offset.saturating_add(usize::from(clamped.y.saturating_sub(pane.y))),
            screen_anchor: clamped,
            last_scroll_offset: scroll_offset,
            lines: BTreeMap::new(),
        };
    }

    /// Updates the drag state with a new pointer position using the last known scroll offset.
    pub fn on_drag(&mut self, pos: Position) -> bool {
        let scroll = self.last_scroll_offset();
        self.on_drag_at(pos, scroll)
    }

    /// Updates the drag state with a new pointer position at `scroll_offset`.
    ///
    /// Returns `true` if text selection is active (newly activated after moving at least
    /// [`DRAG_ACTIVATION_THRESHOLD`] cells or scrolling, or continuing an active drag).
    pub fn on_drag_at(&mut self, pos: Position, scroll_offset: usize) -> bool {
        match std::mem::take(self) {
            Self::Idle => false,
            state @ Self::Selected { .. } => {
                *self = state;
                false
            }
            Self::Pending {
                pane,
                anchor_col,
                anchor_row,
                screen_anchor,
                last_scroll_offset,
                lines,
            } => {
                let cursor = clamp_to_rect(pos, pane);
                let cursor_col = cursor.x.saturating_sub(pane.x);
                let cursor_row =
                    scroll_offset.saturating_add(usize::from(cursor.y.saturating_sub(pane.y)));
                let dist = screen_anchor
                    .x
                    .abs_diff(cursor.x)
                    .saturating_add(screen_anchor.y.abs_diff(cursor.y));
                if dist >= DRAG_ACTIVATION_THRESHOLD || scroll_offset != last_scroll_offset {
                    *self = Self::Active {
                        pane,
                        anchor_col,
                        anchor_row,
                        cursor_col,
                        cursor_row,
                        last_screen_pos: cursor,
                        last_scroll_offset: scroll_offset,
                        lines,
                    };
                    true
                } else {
                    *self = Self::Pending {
                        pane,
                        anchor_col,
                        anchor_row,
                        screen_anchor,
                        last_scroll_offset,
                        lines,
                    };
                    false
                }
            }
            Self::Active {
                pane,
                anchor_col,
                anchor_row,
                lines,
                ..
            } => {
                let cursor = clamp_to_rect(pos, pane);
                let cursor_col = cursor.x.saturating_sub(pane.x);
                let cursor_row =
                    scroll_offset.saturating_add(usize::from(cursor.y.saturating_sub(pane.y)));
                *self = Self::Active {
                    pane,
                    anchor_col,
                    anchor_row,
                    cursor_col,
                    cursor_row,
                    last_screen_pos: cursor,
                    last_scroll_offset: scroll_offset,
                    lines,
                };
                true
            }
        }
    }

    /// Completes the gesture on left-button release using the last known scroll offset.
    ///
    /// Transitions [`Self::Active`] to [`Self::Selected`] (preserving the highlight) and returns
    /// `Some((pane, anchor_screen, cursor_screen))` for legacy callers. A normal click
    /// ([`Self::Pending`]) transitions to [`Self::Idle`] and returns `None`.
    pub fn on_up(&mut self, pos: Position) -> Option<(Rect, Position, Position)> {
        let scroll = self.last_scroll_offset();
        if self.on_up_at(pos, scroll) {
            self.visible_range(scroll)
        } else {
            None
        }
    }

    /// Completes the gesture on left-button release at `scroll_offset`.
    ///
    /// Returns `true` when an active drag committed into [`Self::Selected`] (keeping the
    /// highlight visible for explicit `Ctrl+C` / `y` copy). Returns `false` for a plain click
    /// ([`Self::Pending`] -> [`Self::Idle`]) or when no drag was in progress.
    pub fn on_up_at(&mut self, pos: Position, scroll_offset: usize) -> bool {
        match std::mem::take(self) {
            Self::Active {
                pane,
                anchor_col,
                anchor_row,
                lines,
                ..
            } => {
                let cursor = clamp_to_rect(pos, pane);
                let cursor_col = cursor.x.saturating_sub(pane.x);
                let cursor_row =
                    scroll_offset.saturating_add(usize::from(cursor.y.saturating_sub(pane.y)));
                *self = Self::Selected {
                    pane,
                    anchor_col,
                    anchor_row,
                    cursor_col,
                    cursor_row,
                    lines,
                };
                true
            }
            state @ Self::Selected { .. } => {
                *self = state;
                false
            }
            Self::Idle | Self::Pending { .. } => false,
        }
    }

    /// Captures the visible lines inside `pane` at `scroll_offset` into the selection snapshot.
    ///
    /// A held [`Self::Pending`] press keeps only its anchor row (a plain click never reads
    /// the snapshot), [`Self::Active`] captures the whole pane every frame, and
    /// [`Self::Selected`] only fills in rows inside the selection.
    ///
    /// Also synchronizes the active drag cursor if the user scrolled via mouse wheel without
    /// moving the pointer, and promotes a held [`Self::Pending`] press into [`Self::Active`]
    /// if the pane scrolled while the mouse button is held.
    pub fn record_viewport(&mut self, buf: &Buffer, scroll_offset: usize) {
        match self {
            Self::Idle => {}
            Self::Pending {
                pane,
                anchor_col,
                anchor_row,
                screen_anchor,
                last_scroll_offset,
                lines,
            } => {
                let rows = if scroll_offset == *last_scroll_offset {
                    *anchor_row..=*anchor_row
                } else {
                    ALL_ROWS
                };
                capture_pane_lines(buf, *pane, scroll_offset, lines, rows, true);
                if scroll_offset != *last_scroll_offset {
                    let pane_val = *pane;
                    let a_col = *anchor_col;
                    let a_row = *anchor_row;
                    let screen_pos = *screen_anchor;
                    let c_col = screen_pos.x.saturating_sub(pane_val.x);
                    let c_row = scroll_offset
                        .saturating_add(usize::from(screen_pos.y.saturating_sub(pane_val.y)));
                    let captured = std::mem::take(lines);
                    *self = Self::Active {
                        pane: pane_val,
                        anchor_col: a_col,
                        anchor_row: a_row,
                        cursor_col: c_col,
                        cursor_row: c_row,
                        last_screen_pos: screen_pos,
                        last_scroll_offset: scroll_offset,
                        lines: captured,
                    };
                }
            }
            Self::Active {
                pane,
                cursor_col,
                cursor_row,
                last_screen_pos,
                last_scroll_offset,
                lines,
                ..
            } => {
                capture_pane_lines(buf, *pane, scroll_offset, lines, ALL_ROWS, true);
                if scroll_offset != *last_scroll_offset {
                    *cursor_col = last_screen_pos.x.saturating_sub(pane.x);
                    *cursor_row = scroll_offset
                        .saturating_add(usize::from(last_screen_pos.y.saturating_sub(pane.y)));
                    *last_scroll_offset = scroll_offset;
                }
            }
            Self::Selected {
                pane,
                anchor_row,
                cursor_row,
                lines,
                ..
            } => {
                let rows = (*anchor_row).min(*cursor_row)..=(*anchor_row).max(*cursor_row);
                capture_pane_lines(buf, *pane, scroll_offset, lines, rows, false);
            }
        }
    }

    /// Records the visible pane lines at `scroll_offset` and overlays the highlight style for
    /// any visible portion of an [`Self::Active`] or [`Self::Selected`] selection.
    pub fn record_and_highlight(&mut self, buf: &mut Buffer, scroll_offset: usize, style: Style) {
        self.record_viewport(buf, scroll_offset);
        self.render_highlight(buf, scroll_offset, style);
    }

    /// Overlays `style` (or [`Modifier::REVERSED`] when `style == Style::default()`) on the
    /// visible intersection of an [`Self::Active`] or [`Self::Selected`] selection at
    /// `scroll_offset`.
    pub fn render_highlight(&self, buf: &mut Buffer, scroll_offset: usize, style: Style) {
        let Some((pane, (start_row, start_col), (end_row, end_col))) = self.logical_bounds() else {
            return;
        };
        let effective = pane.intersection(buf.area);
        if effective.width == 0 || effective.height == 0 {
            return;
        }
        let effective_style = if style == Style::default() {
            Style::default().add_modifier(Modifier::REVERSED)
        } else {
            style
        };

        let pane_vis_start =
            scroll_offset.saturating_add(usize::from(effective.y.saturating_sub(pane.y)));
        let pane_vis_end_excl = pane_vis_start.saturating_add(usize::from(effective.height));
        if end_row < pane_vis_start || start_row >= pane_vis_end_excl {
            return;
        }

        let row_lo = start_row.max(pane_vis_start);
        let row_hi = end_row.min(pane_vis_end_excl.saturating_sub(1));
        let max_rel_col = pane.width.saturating_sub(1);

        for abs_row in row_lo..=row_hi {
            let Ok(rel_y) = u16::try_from(abs_row.saturating_sub(scroll_offset)) else {
                continue;
            };
            let screen_y = pane.y.saturating_add(rel_y);
            if screen_y < effective.y || screen_y >= effective.bottom() {
                continue;
            }
            let rel_start = if abs_row == start_row {
                start_col.min(max_rel_col)
            } else {
                0
            };
            let rel_end = if abs_row == end_row {
                end_col.min(max_rel_col)
            } else {
                max_rel_col
            };
            for rel_col in rel_start..=rel_end {
                let screen_x = pane.x.saturating_add(rel_col);
                if screen_x >= effective.x && screen_x < effective.right() {
                    buf[(screen_x, screen_y)].set_style(effective_style);
                }
            }
        }
    }

    /// Returns `-1` when dragging above the pane's top edge, `+1` when dragging below its
    /// bottom edge, and `0` otherwise.
    #[must_use]
    pub fn edge_scroll_delta(&self, raw_row: u16) -> isize {
        let pane = match *self {
            Self::Active { pane, .. } => pane,
            Self::Idle | Self::Pending { .. } | Self::Selected { .. } => return 0,
        };
        if pane.height == 0 {
            return 0;
        }
        if raw_row < pane.y {
            -1
        } else if raw_row >= pane.bottom() {
            1
        } else {
            0
        }
    }

    /// Extracts the full selected text across all captured logical lines (including lines
    /// that scrolled off-screen during the drag).
    ///
    /// Returns `None` if there is no active/committed selection or if the extracted text is empty.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        let (lines, (start_row, start_col), (end_row, end_col)) = match self {
            Self::Active {
                anchor_col,
                anchor_row,
                cursor_col,
                cursor_row,
                lines,
                ..
            }
            | Self::Selected {
                anchor_col,
                anchor_row,
                cursor_col,
                cursor_row,
                lines,
                ..
            } => {
                let (s, e) =
                    normalize_logical((*anchor_row, *anchor_col), (*cursor_row, *cursor_col));
                (lines, s, e)
            }
            Self::Idle | Self::Pending { .. } => return None,
        };

        let mut out_lines = Vec::with_capacity(end_row.saturating_sub(start_row) + 1);
        for abs_row in start_row..=end_row {
            let Some(cells) = lines.get(&abs_row) else {
                continue;
            };
            if cells.is_empty() {
                out_lines.push(String::new());
                continue;
            }
            let max_col = cells.len().saturating_sub(1);
            let mut col = if abs_row == start_row {
                usize::from(start_col).min(max_col)
            } else {
                0
            };
            let col_end = if abs_row == end_row {
                usize::from(end_col).min(max_col)
            } else {
                max_col
            };
            if col > 0 && is_wide_continuation_slice(cells, col) {
                col = col.saturating_add(1);
            }
            let mut line = String::new();
            while col <= col_end {
                let sym = cells[col].as_str();
                if sym.is_empty() {
                    col = col.saturating_add(1);
                    continue;
                }
                let width = UnicodeWidthStr::width(sym);
                if width == 0 {
                    col = col.saturating_add(1);
                    continue;
                }
                line.push_str(sym);
                col = col.saturating_add(width.max(1));
            }
            out_lines.push(line.trim_end_matches(' ').to_owned());
        }

        let joined = out_lines.join("\n");
        if joined.is_empty() {
            None
        } else {
            Some(joined)
        }
    }

    /// Cancels any pending, active, or committed selection immediately.
    pub fn clear(&mut self) {
        *self = Self::Idle;
    }

    /// Returns the pane rectangle for any non-idle state.
    #[must_use]
    pub const fn pane(&self) -> Option<Rect> {
        match *self {
            Self::Pending { pane, .. }
            | Self::Active { pane, .. }
            | Self::Selected { pane, .. } => Some(pane),
            Self::Idle => None,
        }
    }

    /// Returns screen-space `(pane, anchor, cursor)` while [`Self::Active`] or [`Self::Selected`],
    /// projecting from `scroll_offset = 0` (legacy helper; prefer [`Self::render_highlight`] /
    /// [`Self::record_and_highlight`] for scrollable panes).
    #[must_use]
    pub fn active_range(&self) -> Option<(Rect, Position, Position)> {
        self.visible_range(self.last_scroll_offset())
    }

    /// Returns `true` when actively dragging to select text.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }

    /// Returns `true` when a press was recorded and waiting for drag threshold.
    #[must_use]
    pub const fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }

    /// Returns `true` when a selection is committed and kept highlighted after mouse release.
    #[must_use]
    pub const fn has_selection(&self) -> bool {
        matches!(self, Self::Selected { .. })
    }

    /// Returns `true` when either actively dragging or holding a committed selection.
    #[must_use]
    pub const fn is_active_or_selected(&self) -> bool {
        matches!(self, Self::Active { .. } | Self::Selected { .. })
    }

    const fn last_scroll_offset(&self) -> usize {
        match *self {
            Self::Pending {
                last_scroll_offset, ..
            }
            | Self::Active {
                last_scroll_offset, ..
            } => last_scroll_offset,
            Self::Idle | Self::Selected { .. } => 0,
        }
    }

    fn logical_bounds(&self) -> Option<LogicalBounds> {
        match *self {
            Self::Active {
                pane,
                anchor_col,
                anchor_row,
                cursor_col,
                cursor_row,
                ..
            }
            | Self::Selected {
                pane,
                anchor_col,
                anchor_row,
                cursor_col,
                cursor_row,
                ..
            } => {
                let (start, end) =
                    normalize_logical((anchor_row, anchor_col), (cursor_row, cursor_col));
                Some((pane, start, end))
            }
            Self::Idle | Self::Pending { .. } => None,
        }
    }

    fn visible_range(&self, scroll_offset: usize) -> Option<(Rect, Position, Position)> {
        let (pane, (a_row, a_col), (c_row, c_col)) = match *self {
            Self::Active {
                pane,
                anchor_col,
                anchor_row,
                cursor_col,
                cursor_row,
                ..
            }
            | Self::Selected {
                pane,
                anchor_col,
                anchor_row,
                cursor_col,
                cursor_row,
                ..
            } => (pane, (anchor_row, anchor_col), (cursor_row, cursor_col)),
            Self::Idle | Self::Pending { .. } => return None,
        };
        let to_pos = |row: usize, col: u16| -> Position {
            let max_y = pane.height.saturating_sub(1);
            let rel_y = if row < scroll_offset {
                0
            } else {
                u16::try_from(row - scroll_offset)
                    .unwrap_or(max_y)
                    .min(max_y)
            };
            let max_x = pane.width.saturating_sub(1);
            Position::new(
                pane.x.saturating_add(col.min(max_x)),
                pane.y.saturating_add(rel_y),
            )
        };
        Some((pane, to_pos(a_row, a_col), to_pos(c_row, c_col)))
    }
}

type LogicalPoint = (usize, u16);
type LogicalBounds = (Rect, LogicalPoint, LogicalPoint);

const fn normalize_logical(a: LogicalPoint, b: LogicalPoint) -> (LogicalPoint, LogicalPoint) {
    if a.0 < b.0 || (a.0 == b.0 && a.1 <= b.1) {
        (a, b)
    } else {
        (b, a)
    }
}

const ALL_ROWS: RangeInclusive<usize> = 0..=usize::MAX;

/// Snapshots the visible pane rows whose logical row falls inside `rows`.
fn capture_pane_lines(
    buf: &Buffer,
    pane: Rect,
    scroll_offset: usize,
    lines: &mut BTreeMap<usize, Vec<String>>,
    rows: RangeInclusive<usize>,
    overwrite: bool,
) {
    let effective = pane.intersection(buf.area);
    if effective.width == 0 || effective.height == 0 {
        return;
    }
    let width = usize::from(pane.width);
    for screen_y in effective.y..effective.bottom() {
        let rel_y = usize::from(screen_y.saturating_sub(pane.y));
        let abs_row = scroll_offset.saturating_add(rel_y);
        if !rows.contains(&abs_row) || (!overwrite && lines.contains_key(&abs_row)) {
            continue;
        }
        let mut row_cells = Vec::with_capacity(width);
        for rel_x in 0..pane.width {
            let screen_x = pane.x.saturating_add(rel_x);
            if screen_x >= effective.x && screen_x < effective.right() {
                row_cells.push(buf[(screen_x, screen_y)].symbol().to_owned());
            } else {
                row_cells.push(String::new());
            }
        }
        lines.insert(abs_row, row_cells);
    }
}

fn is_wide_continuation_slice(cells: &[String], col: usize) -> bool {
    let cur = cells[col].as_str();
    if cur != " " && !cur.is_empty() {
        return false;
    }
    let prev = cells[col - 1].as_str();
    UnicodeWidthStr::width(prev) >= 2
}

/// Orders two positions in reading order (top-left to bottom-right).
#[must_use]
pub const fn normalize_range(a: Position, b: Position) -> (Position, Position) {
    if a.y < b.y || (a.y == b.y && a.x <= b.x) {
        (a, b)
    } else {
        (b, a)
    }
}

/// Extracts plain text from a rendered Ratatui [`Buffer`] between `anchor` and `cursor`,
/// strictly clamped to `pane` (and `buf.area`).
///
/// - Handles forward and backward drags as well as single-line and multi-line selections.
/// - Skips trailing continuation cells of wide CJK/emoji glyphs (display width >= 2) and
///   empty/zero-width continuation cells so wide characters are never duplicated.
/// - Trims trailing ASCII spaces on each selected line and joins lines with `'\n'`.
#[must_use]
pub fn extract_selection_text(
    buf: &Buffer,
    pane: Rect,
    anchor: Position,
    cursor: Position,
) -> String {
    let effective = pane.intersection(buf.area);
    if effective.width == 0 || effective.height == 0 {
        return String::new();
    }

    let (start, end) = normalize_range(
        clamp_to_rect(anchor, effective),
        clamp_to_rect(cursor, effective),
    );
    let max_col = effective.right().saturating_sub(1);
    let line_count = usize::from(end.y.saturating_sub(start.y)) + 1;
    let mut lines = Vec::with_capacity(line_count);

    for row in start.y..=end.y {
        let mut col = if row == start.y { start.x } else { effective.x };
        let col_end = if row == end.y { end.x } else { max_col };
        let mut line = String::new();

        // If selection starts on the trailing placeholder cell of a wide glyph immediately
        // to its left, skip the placeholder so no spurious leading space is emitted.
        if col > effective.x && is_wide_continuation(buf, col, row) {
            col = col.saturating_add(1);
        }

        while col <= col_end {
            let sym = buf[(col, row)].symbol();
            if sym.is_empty() {
                col = col.saturating_add(1);
                continue;
            }
            let width = UnicodeWidthStr::width(sym);
            if width == 0 {
                col = col.saturating_add(1);
                continue;
            }
            line.push_str(sym);
            let step = u16::try_from(width).unwrap_or(1).max(1);
            col = col.saturating_add(step);
        }

        lines.push(line.trim_end_matches(' ').to_owned());
    }

    lines.join("\n")
}

/// Overlays a selection highlight style onto cells between `anchor` and `cursor`,
/// strictly clamped to `pane` (and `buf.area`).
///
/// When `style == Style::default()`, [`Modifier::REVERSED`] is applied automatically.
pub fn render_selection_highlight(
    buf: &mut Buffer,
    pane: Rect,
    anchor: Position,
    cursor: Position,
    style: Style,
) {
    let effective = pane.intersection(buf.area);
    if effective.width == 0 || effective.height == 0 {
        return;
    }

    let effective_style = if style == Style::default() {
        Style::default().add_modifier(Modifier::REVERSED)
    } else {
        style
    };

    let (start, end) = normalize_range(
        clamp_to_rect(anchor, effective),
        clamp_to_rect(cursor, effective),
    );
    let max_col = effective.right().saturating_sub(1);

    for row in start.y..=end.y {
        let col_start = if row == start.y { start.x } else { effective.x };
        let col_end = if row == end.y { end.x } else { max_col };
        for col in col_start..=col_end {
            buf[(col, row)].set_style(effective_style);
        }
    }
}

/// Encodes `text` as an OSC 52 terminal clipboard escape sequence (`\x1b]52;c;<b64>\x07`).
#[must_use]
pub fn encode_osc52(text: &str) -> String {
    let b64 = encode_base64(text.as_bytes());
    let mut out = String::with_capacity(b64.len() + 8);
    out.push_str("\x1b]52;c;");
    out.push_str(&b64);
    out.push('\x07');
    out
}

/// Encodes `text` as an OSC 52 sequence wrapped in a tmux DCS passthrough envelope
/// (`\x1bPtmux;\x1b\x1b]52;c;<b64>\x07\x1b\\`).
#[must_use]
pub fn encode_osc52_tmux(text: &str) -> String {
    let b64 = encode_base64(text.as_bytes());
    let mut out = String::with_capacity(b64.len() + 18);
    out.push_str("\x1bPtmux;\x1b\x1b]52;c;");
    out.push_str(&b64);
    out.push_str("\x07\x1b\\");
    out
}

/// Encodes `text` as an OSC 52 clipboard sequence, wrapping in tmux DCS passthrough
/// when `in_tmux` is `true` and emitting a plain OSC 52 sequence when `false`.
#[must_use]
pub fn encode_osc52_with_tmux(text: &str, in_tmux: bool) -> String {
    if in_tmux {
        encode_osc52_tmux(text)
    } else {
        encode_osc52(text)
    }
}

/// Encodes `text` as an OSC 52 clipboard sequence, automatically wrapping in tmux DCS
/// passthrough when running inside tmux (non-empty `TMUX` environment variable).
#[must_use]
pub fn encode_osc52_auto(text: &str) -> String {
    let in_tmux = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
    encode_osc52_with_tmux(text, in_tmux)
}

fn is_wide_continuation(buf: &Buffer, col: u16, row: u16) -> bool {
    let cur = buf[(col, row)].symbol();
    if cur != " " && !cur.is_empty() {
        return false;
    }
    let prev = buf[(col.saturating_sub(1), row)].symbol();
    UnicodeWidthStr::width(prev) >= 2
}

const fn clamp_to_rect(pos: Position, rect: Rect) -> Position {
    if rect.width == 0 || rect.height == 0 {
        return Position::new(rect.x, rect.y);
    }
    let max_x = rect.x.saturating_add(rect.width.saturating_sub(1));
    let max_y = rect.y.saturating_add(rect.height.saturating_sub(1));
    let x = if pos.x < rect.x {
        rect.x
    } else if pos.x > max_x {
        max_x
    } else {
        pos.x
    };
    let y = if pos.y < rect.y {
        rect.y
    } else if pos.y > max_y {
        max_y
    } else {
        pos.y
    };
    Position::new(x, y)
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use ratatui_core::style::Color;

    use super::*;

    #[test]
    fn drag_threshold_clamping_and_persistent_selection() {
        let pane = Rect::new(2, 1, 20, 5);
        let mut sel = DragSelectionState::default();

        sel.on_down(pane, Position::new(5, 2));
        assert!(sel.is_pending());
        assert!(!sel.on_drag(Position::new(6, 2)));
        assert_eq!(sel.on_up(Position::new(6, 2)), None);
        assert_eq!(sel, DragSelectionState::Idle);

        sel.on_down(pane, Position::new(5, 2));
        assert!(sel.on_drag(Position::new(6, 3)));
        assert!(sel.is_active());
        assert!(sel.on_drag(Position::new(99, 99)));
        assert_eq!(
            sel.active_range(),
            Some((pane, Position::new(5, 2), Position::new(21, 5)))
        );
        assert_eq!(
            sel.on_up(Position::new(10, 3)),
            Some((pane, Position::new(5, 2), Position::new(10, 3)))
        );
        // Mouse-up keeps the selection committed (Selected) until explicitly cleared or clicked.
        assert!(sel.has_selection());
        assert!(!sel.is_active());
        assert_eq!(
            sel.active_range(),
            Some((pane, Position::new(5, 2), Position::new(10, 3)))
        );

        // Plain click clears the previous selection on release.
        sel.on_down(pane, Position::new(3, 1));
        assert!(sel.is_pending());
        assert!(!sel.on_up_at(Position::new(3, 1), 0));
        assert_eq!(sel, DragSelectionState::Idle);
    }

    #[test]
    fn scroll_aware_offscreen_drag_copy_and_persistent_highlight() {
        let pane = Rect::new(2, 1, 24, 5);
        let doc: Vec<String> = (0..30)
            .map(|i| {
                if i == 2 {
                    "항목 02 한글 시작".to_string()
                } else {
                    format!("Line {i:02} body text")
                }
            })
            .collect();
        let draw_viewport = |scroll: usize| -> Buffer {
            let mut buf = Buffer::empty(Rect::new(0, 0, 30, 8));
            for rel_y in 0..pane.height {
                let idx = scroll + usize::from(rel_y);
                if let Some(text) = doc.get(idx) {
                    buf.set_string(pane.x, pane.y + rel_y, text, Style::default());
                }
            }
            buf
        };

        let mut sel = DragSelectionState::default();
        // Start drag at scroll=0, row 2 ("항목 02 한글 시작"), col 0.
        sel.on_down_at(pane, Position::new(pane.x, pane.y + 2), 0);
        let mut buf0 = draw_viewport(0);
        sel.record_and_highlight(&mut buf0, 0, Style::default());

        // Drag down to bottom of viewport and scroll smoothly down in steps of 3.
        assert!(sel.on_drag_at(Position::new(pane.x + 10, pane.y + 4), 0));
        assert_eq!(sel.edge_scroll_delta(pane.y - 1), -1);
        assert_eq!(sel.edge_scroll_delta(pane.bottom()), 1);
        assert_eq!(sel.edge_scroll_delta(pane.y + 2), 0);

        for scroll in (3..=12).step_by(3) {
            let mut buf = draw_viewport(scroll);
            sel.record_and_highlight(&mut buf, scroll, Style::default());
        }
        // Release at scroll=12, row 14 ("Line 14 body text"), col 6 ("Line 14").
        assert!(sel.on_up_at(Position::new(pane.x + 6, pane.y + 2), 12));
        assert!(sel.has_selection());

        let copied = sel
            .selected_text()
            .expect("expected offscreen + onscreen text");
        let lines: Vec<&str> = copied.lines().collect();
        assert_eq!(lines.len(), 13);
        assert_eq!(lines[0], "항목 02 한글 시작");
        assert_eq!(lines[1], "Line 03 body text");
        assert_eq!(lines[11], "Line 13 body text");
        assert_eq!(lines[12], "Line 14");

        // Scrolling back up while Selected projects the highlight onto row 2 again.
        let mut buf_back = draw_viewport(0);
        sel.record_and_highlight(&mut buf_back, 0, Style::default());
        assert!(!buf_back[(pane.x, pane.y + 1)]
            .modifier
            .contains(Modifier::REVERSED));
        assert!(buf_back[(pane.x, pane.y + 2)]
            .modifier
            .contains(Modifier::REVERSED));
        assert!(buf_back[(pane.x, pane.y + 4)]
            .modifier
            .contains(Modifier::REVERSED));
    }

    #[test]
    fn plain_click_keeps_one_row_and_selected_never_grows_past_its_range() {
        let pane = Rect::new(0, 0, 12, 5);
        let draw_viewport = |scroll: usize| -> Buffer {
            let mut buf = Buffer::empty(Rect::new(0, 0, 12, 5));
            for rel_y in 0..pane.height {
                let text = format!("row {:03}", scroll + usize::from(rel_y));
                buf.set_string(0, rel_y, text, Style::default());
            }
            buf
        };
        let captured_rows = |sel: &DragSelectionState| -> Vec<usize> {
            match sel {
                DragSelectionState::Pending { lines, .. }
                | DragSelectionState::Active { lines, .. }
                | DragSelectionState::Selected { lines, .. } => lines.keys().copied().collect(),
                DragSelectionState::Idle => Vec::new(),
            }
        };

        // A held press snapshots only its anchor row, not the whole pane.
        let mut sel = DragSelectionState::default();
        sel.on_down_at(pane, Position::new(0, 1), 0);
        sel.record_viewport(&draw_viewport(0), 0);
        sel.record_viewport(&draw_viewport(0), 0);
        assert_eq!(captured_rows(&sel), vec![1]);

        // Select rows 1..=2 without an Active frame: Selected fills in the missing row 2.
        assert!(sel.on_drag_at(Position::new(6, 2), 0));
        assert!(sel.on_up_at(Position::new(6, 2), 0));
        sel.record_viewport(&draw_viewport(0), 0);
        assert_eq!(captured_rows(&sel), vec![1, 2]);

        // Scrolling far away with the selection kept must not accumulate more rows.
        for scroll in (5..500).step_by(5) {
            sel.record_viewport(&draw_viewport(scroll), scroll);
        }
        assert_eq!(captured_rows(&sel), vec![1, 2]);
        assert_eq!(sel.selected_text().as_deref(), Some("row 001\nrow 002"));
    }

    #[test]
    fn extract_cjk_emoji_and_multiline_clamped() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 2));
        buf.set_string(0, 0, "SB│안녕 Rust 🚀!  ", Style::default());
        buf.set_string(0, 1, "SB│Second line    ", Style::default());
        let pane = Rect::new(3, 0, 17, 2);

        assert_eq!(
            extract_selection_text(&buf, pane, Position::new(0, 0), Position::new(19, 1)),
            "안녕 Rust 🚀!\nSecond line"
        );
        assert_eq!(
            extract_selection_text(&buf, pane, Position::new(11, 0), Position::new(4, 0)),
            "녕 Rust"
        );
    }

    #[test]
    fn highlight_and_osc52() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 10, 2));
        let pane = Rect::new(1, 0, 8, 2);
        render_selection_highlight(
            &mut buf,
            pane,
            Position::new(2, 0),
            Position::new(4, 0),
            Style::default(),
        );
        assert!(buf[(2, 0)].modifier.contains(Modifier::REVERSED));
        assert!(!buf[(5, 0)].modifier.contains(Modifier::REVERSED));

        render_selection_highlight(
            &mut buf,
            pane,
            Position::new(3, 1),
            Position::new(4, 1),
            Style::default().bg(Color::Blue),
        );
        assert_eq!(buf[(3, 1)].bg, Color::Blue);

        assert_eq!(encode_osc52(""), "\x1b]52;c;\x07");
        assert_eq!(encode_osc52("f"), "\x1b]52;c;Zg==\x07");
        assert_eq!(encode_osc52("fo"), "\x1b]52;c;Zm8=\x07");
        assert_eq!(encode_osc52("foo"), "\x1b]52;c;Zm9v\x07");
        assert_eq!(encode_osc52("한글"), "\x1b]52;c;7ZWc6riA\x07");
        assert_eq!(
            encode_osc52_tmux("Hello"),
            "\x1bPtmux;\x1b\x1b]52;c;SGVsbG8=\x07\x1b\\"
        );
    }

    #[test]
    fn encode_osc52_with_tmux_and_auto_utf8_cjk() {
        let samples = ["", "Hello, world!", "한글", "한글 日本語 中文 🚀"];
        for text in samples {
            let plain = encode_osc52_with_tmux(text, false);
            assert_eq!(plain, encode_osc52(text));
            assert!(plain.starts_with("\x1b]52;c;"));
            assert!(plain.ends_with('\x07'));

            let tmux = encode_osc52_with_tmux(text, true);
            assert_eq!(tmux, encode_osc52_tmux(text));
            assert!(tmux.starts_with("\x1bPtmux;\x1b\x1b]52;c;"));
            assert!(tmux.ends_with("\x07\x1b\\"));
        }

        // Verify exact UTF-8/CJK base64 payload in both plain and tmux modes.
        assert_eq!(
            encode_osc52_with_tmux("한글", false),
            "\x1b]52;c;7ZWc6riA\x07"
        );
        assert_eq!(
            encode_osc52_with_tmux("한글", true),
            "\x1bPtmux;\x1b\x1b]52;c;7ZWc6riA\x07\x1b\\"
        );

        // encode_osc52_auto matches the current process's TMUX environment setting.
        let in_tmux = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
        assert_eq!(
            encode_osc52_auto("한글 🚀"),
            encode_osc52_with_tmux("한글 🚀", in_tmux)
        );
    }
}
