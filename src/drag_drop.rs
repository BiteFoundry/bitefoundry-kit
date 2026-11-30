//! Generic item drag-and-drop & reorder state machine, geometry helpers, and Ratatui renderers.

use ratatui_core::buffer::Buffer;
use ratatui_core::layout::{Position, Rect};
use ratatui_core::style::Style;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Minimum Manhattan distance (`|dx| + |dy|`) in cells to promote `Pending -> Active`.
pub const DRAG_DROP_THRESHOLD: u16 = 2;

const MAX_GHOST_PAYLOAD_COLS: usize = 22;
const MAX_GHOST_TARGET_COLS: usize = 20;

/// Relative vertical drop region within a row or container rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalZone {
    Before,
    Into,
    After,
}

/// Resolved drop target specifying target identifier `T` and relative placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropPosition<T> {
    Before(T),
    Into(T),
    After(T),
}

impl<T> DropPosition<T> {
    /// Returns a reference to the underlying target identifier `T`.
    #[must_use]
    pub const fn target(&self) -> &T {
        match self {
            Self::Before(target) | Self::Into(target) | Self::After(target) => target,
        }
    }

    /// Returns `true` when this position is [`Self::Into`].
    #[must_use]
    pub const fn is_into(&self) -> bool {
        matches!(self, Self::Into(_))
    }

    /// Returns `true` when this position is [`Self::Before`].
    #[must_use]
    pub const fn is_before(&self) -> bool {
        matches!(self, Self::Before(_))
    }

    /// Returns `true` when this position is [`Self::After`].
    #[must_use]
    pub const fn is_after(&self) -> bool {
        matches!(self, Self::After(_))
    }
}

/// Visual and semantic feedback describing the currently hovered drop target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropFeedback<T> {
    pub position: DropPosition<T>,
    pub target_rect: Rect,
    pub label: String,
    pub valid: bool,
}

impl<T> DropFeedback<T> {
    /// Constructs valid drop feedback for `position` rendered at `target_rect`.
    #[must_use]
    pub fn valid(position: DropPosition<T>, target_rect: Rect, label: impl Into<String>) -> Self {
        Self {
            position,
            target_rect,
            label: label.into(),
            valid: true,
        }
    }

    /// Constructs invalid drop feedback (e.g. dropping a folder into itself).
    #[must_use]
    pub fn invalid(position: DropPosition<T>, target_rect: Rect, label: impl Into<String>) -> Self {
        Self {
            position,
            target_rect,
            label: label.into(),
            valid: false,
        }
    }
}

/// Step result returned by [`DragDropState::on_drag`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragStep {
    NotEngaged,
    StillPending,
    Activated,
    Moved,
}

/// Completion outcome returned by [`DragDropState::on_up`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DragDropOutcome<P, T> {
    Ignored,
    ClickedWithoutDrag(P),
    Dropped { payload: P, target: DropPosition<T> },
    Cancelled,
}

/// Generic state machine for item drag-and-drop and list/tree reordering.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DragDropState<P, T> {
    #[default]
    Idle,
    Pending {
        payload: P,
        label: String,
        anchor: Position,
    },
    Active {
        payload: P,
        label: String,
        anchor: Position,
        cursor: Position,
        feedback: Option<DropFeedback<T>>,
    },
}

impl<P, T> DragDropState<P, T> {
    /// Creates a new [`Self::Idle`] drag-and-drop state.
    #[must_use]
    pub const fn new() -> Self {
        Self::Idle
    }

    /// Begins a pending drag gesture on `payload` at `anchor`.
    pub fn begin_pending(&mut self, payload: P, label: impl Into<String>, anchor: Position) {
        *self = Self::Pending {
            payload,
            label: label.into(),
            anchor,
        };
    }

    /// Processes a pointer drag movement to `cursor`.
    ///
    /// Promotes [`Self::Pending`] to [`Self::Active`] once Manhattan distance from `anchor`
    /// reaches [`DRAG_DROP_THRESHOLD`], updates `cursor` while [`Self::Active`], and returns
    /// [`DragStep::NotEngaged`] when [`Self::Idle`].
    pub fn on_drag(&mut self, cursor: Position) -> DragStep {
        match self {
            Self::Idle => DragStep::NotEngaged,
            Self::Pending { anchor, .. } => {
                let dist = anchor
                    .x
                    .abs_diff(cursor.x)
                    .saturating_add(anchor.y.abs_diff(cursor.y));
                if dist >= DRAG_DROP_THRESHOLD {
                    if let Self::Pending {
                        payload,
                        label,
                        anchor,
                    } = std::mem::take(self)
                    {
                        *self = Self::Active {
                            payload,
                            label,
                            anchor,
                            cursor,
                            feedback: None,
                        };
                    }
                    DragStep::Activated
                } else {
                    DragStep::StillPending
                }
            }
            Self::Active {
                cursor: active_cursor,
                ..
            } => {
                *active_cursor = cursor;
                DragStep::Moved
            }
        }
    }

    /// Updates the hovered drop feedback while [`Self::Active`]; no-op otherwise.
    pub fn set_feedback(&mut self, feedback: Option<DropFeedback<T>>) {
        if let Self::Active { feedback: slot, .. } = self {
            *slot = feedback;
        }
    }

    /// Completes the gesture on pointer release and resets the state to [`Self::Idle`].
    pub fn on_up(&mut self, cursor: Position) -> DragDropOutcome<P, T> {
        let _ = cursor;
        match std::mem::take(self) {
            Self::Idle => DragDropOutcome::Ignored,
            Self::Pending { payload, .. } => DragDropOutcome::ClickedWithoutDrag(payload),
            Self::Active {
                payload,
                feedback: Some(fb),
                ..
            } if fb.valid => DragDropOutcome::Dropped {
                payload,
                target: fb.position,
            },
            Self::Active { .. } => DragDropOutcome::Cancelled,
        }
    }

    /// Cancels any pending or active drag and resets the state to [`Self::Idle`].
    ///
    /// Returns `true` if a drag was previously pending or active, or `false` if already idle.
    pub fn cancel(&mut self) -> bool {
        let was_engaged = self.is_engaged();
        *self = Self::Idle;
        was_engaged
    }

    /// Returns `true` when in [`Self::Idle`].
    #[must_use]
    pub const fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }

    /// Returns `true` when in [`Self::Pending`].
    #[must_use]
    pub const fn is_pending(&self) -> bool {
        matches!(self, Self::Pending { .. })
    }

    /// Returns `true` when in [`Self::Active`].
    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }

    /// Returns `true` when either [`Self::Pending`] or [`Self::Active`].
    #[must_use]
    pub const fn is_engaged(&self) -> bool {
        !self.is_idle()
    }

    /// Returns the dragged payload when [`Self::Active`].
    #[must_use]
    pub const fn active_payload(&self) -> Option<&P> {
        match self {
            Self::Active { payload, .. } => Some(payload),
            Self::Idle | Self::Pending { .. } => None,
        }
    }

    /// Returns the payload when either [`Self::Pending`] or [`Self::Active`].
    #[must_use]
    pub const fn pending_or_active_payload(&self) -> Option<&P> {
        match self {
            Self::Pending { payload, .. } | Self::Active { payload, .. } => Some(payload),
            Self::Idle => None,
        }
    }

    /// Returns the drag label when [`Self::Active`].
    #[must_use]
    pub fn active_label(&self) -> Option<&str> {
        match self {
            Self::Active { label, .. } => Some(label.as_str()),
            Self::Idle | Self::Pending { .. } => None,
        }
    }

    /// Returns the current pointer position when [`Self::Active`].
    #[must_use]
    pub const fn active_cursor(&self) -> Option<Position> {
        match self {
            Self::Active { cursor, .. } => Some(*cursor),
            Self::Idle | Self::Pending { .. } => None,
        }
    }

    /// Returns the current drop feedback when [`Self::Active`].
    #[must_use]
    pub const fn active_feedback(&self) -> Option<&DropFeedback<T>> {
        match self {
            Self::Active { feedback, .. } => feedback.as_ref(),
            Self::Idle | Self::Pending { .. } => None,
        }
    }
}

/// Classifies a vertical pointer coordinate `cursor_y` relative to `row_rect`.
///
/// - When `allow_into` is `false`:
///   - For `row_rect.height <= 1`, returns [`VerticalZone::Before`] when `cursor_y <= row_rect.y`,
///     otherwise [`VerticalZone::After`].
///   - For `row_rect.height >= 2`, splits at `row_rect.y + row_rect.height / 2` into
///     [`VerticalZone::Before`] (upper half) and [`VerticalZone::After`] (lower half).
/// - When `allow_into` is `true`:
///   - For `row_rect.height <= 2`, always returns [`VerticalZone::Into`].
///   - For `row_rect.height >= 3`, returns [`VerticalZone::Before`] on the top row
///     (`cursor_y <= row_rect.y`), [`VerticalZone::After`] on the bottom row
///     (`cursor_y >= row_rect.y + row_rect.height - 1`), and [`VerticalZone::Into`] in between.
#[must_use]
pub const fn classify_vertical_drop(
    row_rect: Rect,
    cursor_y: u16,
    allow_into: bool,
) -> VerticalZone {
    if !allow_into {
        if row_rect.height <= 1 {
            if cursor_y <= row_rect.y {
                VerticalZone::Before
            } else {
                VerticalZone::After
            }
        } else {
            let mid = row_rect.y.saturating_add(row_rect.height / 2);
            if cursor_y < mid {
                VerticalZone::Before
            } else {
                VerticalZone::After
            }
        }
    } else if row_rect.height <= 2 {
        VerticalZone::Into
    } else if cursor_y <= row_rect.y {
        VerticalZone::Before
    } else if cursor_y >= row_rect.y.saturating_add(row_rect.height.saturating_sub(1)) {
        VerticalZone::After
    } else {
        VerticalZone::Into
    }
}

/// Computes an edge auto-scroll step (`-1`, `0`, or `+1`) for a scrollable `pane` during drag.
///
/// Returns `-1` on or above the top row of `pane`, `+1` on or below the bottom row of `pane`
/// when `pane.height >= 3`, and `0` otherwise.
#[must_use]
pub const fn auto_scroll_delta(pane: Rect, cursor_y: u16) -> i16 {
    if pane.height < 3 {
        return 0;
    }
    if cursor_y <= pane.y {
        -1
    } else if cursor_y >= pane.y.saturating_add(pane.height.saturating_sub(1)) {
        1
    } else {
        0
    }
}

/// Renders the drop target indicator described by `feedback` into `buf`.
///
/// - For [`DropPosition::Into`]: clips `feedback.target_rect` to `buf.area`, applies the highlight
///   style across the rectangle while preserving existing cell symbols, and writes a compact
///   right-aligned badge (`" ↳ Drop "` when valid or `" ✕ "` when invalid) when `rect.width >= 10`.
/// - For [`DropPosition::Before`] / [`DropPosition::After`]: draws a horizontal insertion bar
///   (`"━"`) across `target_rect`'s horizontal span clamped to `buf.area` at `target_rect.y`
///   (`Before`) or `target_rect.bottom().saturating_sub(1)` (`After`), prefixed with `"▸"` when
///   width `>= 2`.
pub fn render_drop_indicator<T>(
    buf: &mut Buffer,
    feedback: &DropFeedback<T>,
    accent_style: Style,
    invalid_style: Style,
) {
    let area = buf.area;
    if area.width == 0 || area.height == 0 {
        return;
    }

    let rect = feedback.target_rect.intersection(area);
    if rect.width == 0 || rect.height == 0 {
        return;
    }

    let style = if feedback.valid {
        accent_style
    } else {
        invalid_style
    };

    match feedback.position {
        DropPosition::Into(_) => {
            for row in rect.y..rect.bottom() {
                for col in rect.x..rect.right() {
                    buf[(col, row)].set_style(style);
                }
            }
            if rect.width >= 10 {
                let badge = if feedback.valid {
                    " ↳ Drop "
                } else {
                    " ✕ "
                };
                let badge_w = u16::try_from(UnicodeWidthStr::width(badge)).unwrap_or(0);
                if badge_w > 0 && badge_w <= rect.width {
                    let x = rect.right().saturating_sub(badge_w);
                    let y = rect.y;
                    clear_split_wide_left(buf, x, y);
                    buf.set_stringn(x, y, badge, usize::from(badge_w), style);
                }
            }
        }
        DropPosition::Before(_) | DropPosition::After(_) => {
            let raw_y = if feedback.position.is_before() {
                feedback.target_rect.y
            } else {
                feedback.target_rect.bottom().saturating_sub(1)
            };
            let y = raw_y.clamp(area.y, area.bottom().saturating_sub(1));
            let x_start = rect.x;
            let x_end = rect.right();

            clear_split_wide_left(buf, x_start, y);
            if rect.width >= 2 {
                buf[(x_start, y)].set_symbol("▸").set_style(style);
                for col in x_start.saturating_add(1)..x_end {
                    buf[(col, y)].set_symbol("━").set_style(style);
                }
            } else {
                buf[(x_start, y)].set_symbol("━").set_style(style);
            }
        }
    }
}

/// Renders a compact floating drag ghost label near `cursor`, CJK-safely truncated and clamped
/// inside `buf.area`.
///
/// Positioned at `(cursor.x + 2, cursor.y + 1)` by default, automatically flipping left or above
/// `cursor` if it would overflow `buf.area.right()` or `buf.area.bottom()`.
pub fn render_drag_ghost<T>(
    buf: &mut Buffer,
    cursor: Position,
    payload_label: &str,
    feedback: Option<&DropFeedback<T>>,
    style: Style,
    invalid_style: Style,
) {
    let area = buf.area;
    if area.width == 0 || area.height == 0 {
        return;
    }

    let max_total = usize::from(area.width.saturating_sub(2));
    if max_total == 0 {
        return;
    }

    let short_payload = truncate_display_width(payload_label, MAX_GHOST_PAYLOAD_COLS);
    let (raw_text, active_style) = match feedback {
        Some(fb) if fb.valid => {
            let short_target = truncate_display_width(&fb.label, MAX_GHOST_TARGET_COLS);
            let text = if short_target.is_empty() {
                format!(" ⠿ {short_payload} ")
            } else {
                format!(" ⠿ {short_payload} → {short_target} ")
            };
            (text, style)
        }
        Some(fb) => {
            let short_target = truncate_display_width(&fb.label, MAX_GHOST_TARGET_COLS);
            let text = if short_target.is_empty() {
                String::from(" ✕ ")
            } else {
                format!(" ✕ {short_target} ")
            };
            (text, invalid_style)
        }
        None => (format!(" ⠿ {short_payload} "), style),
    };

    let text = truncate_display_width(&raw_text, max_total);
    let ghost_w = u16::try_from(UnicodeWidthStr::width(text.as_str())).unwrap_or(0);
    if ghost_w == 0 || ghost_w > area.width {
        return;
    }

    let max_x = area.right().saturating_sub(ghost_w);
    let pref_x = cursor.x.saturating_add(2);
    let x = if pref_x >= area.x && pref_x.saturating_add(ghost_w) <= area.right() {
        pref_x
    } else {
        cursor
            .x
            .saturating_sub(ghost_w.saturating_add(1))
            .clamp(area.x, max_x)
    };

    let max_y = area.bottom().saturating_sub(1);
    let pref_y = cursor.y.saturating_add(1);
    let y = if pref_y >= area.y && pref_y < area.bottom() {
        pref_y
    } else if pref_y >= area.bottom() {
        cursor.y.saturating_sub(1).clamp(area.y, max_y)
    } else {
        area.y
    };

    clear_split_wide_left(buf, x, y);
    buf.set_stringn(x, y, &text, usize::from(ghost_w), active_style);
}

/// Convenience renderer drawing the drop indicator (if present) and floating drag ghost when
/// `state` is [`DragDropState::Active`]. No-op for [`DragDropState::Idle`] and
/// [`DragDropState::Pending`].
pub fn render_drag_drop_overlay<P, T>(
    buf: &mut Buffer,
    state: &DragDropState<P, T>,
    accent_style: Style,
    ghost_style: Style,
    invalid_style: Style,
) {
    let DragDropState::Active {
        label,
        cursor,
        feedback,
        ..
    } = state
    else {
        return;
    };

    if let Some(fb) = feedback {
        render_drop_indicator(buf, fb, accent_style, invalid_style);
    }
    render_drag_ghost(
        buf,
        *cursor,
        label,
        feedback.as_ref(),
        ghost_style,
        invalid_style,
    );
}

fn truncate_display_width(input: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }

    let sanitized: String = input
        .chars()
        .map(|ch| {
            if matches!(ch, '\r' | '\n' | '\t') {
                ' '
            } else {
                ch
            }
        })
        .collect();

    if UnicodeWidthStr::width(sanitized.as_str()) <= max_cols {
        return sanitized;
    }

    let ell_w = UnicodeWidthChar::width('…').unwrap_or(1);
    let append_ellipsis = max_cols > ell_w;
    let budget = if append_ellipsis {
        max_cols - ell_w
    } else {
        max_cols
    };

    let mut out = String::new();
    let mut used = 0;
    for ch in sanitized.chars() {
        let w = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w > budget {
            break;
        }
        out.push(ch);
        used += w;
    }

    if append_ellipsis || (out.is_empty() && ell_w <= max_cols) {
        out.push('…');
    }
    out
}

fn clear_split_wide_left(buf: &mut Buffer, x: u16, y: u16) {
    if x <= buf.area.x || y < buf.area.y || y >= buf.area.bottom() {
        return;
    }
    let prev_x = x.saturating_sub(1);
    if UnicodeWidthStr::width(buf[(prev_x, y)].symbol()) >= 2 {
        buf[(prev_x, y)].set_symbol(" ");
    }
}
