//! Pane divider drag resizing and generous grab-target geometry.

use ratatui_core::layout::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveDivider<Id> {
    id: Id,
    start_col: u16,
    initial_width: u16,
    current_width: u16,
}

/// Tracks an interactive mouse drag on a vertical pane divider (`│`).
///
/// Generic over a lightweight divider identifier (`Id: Copy + Eq`), defaulting to `u8`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneDividerDrag<Id = u8> {
    active: Option<ActiveDivider<Id>>,
}

impl<Id> Default for PaneDividerDrag<Id> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Id> PaneDividerDrag<Id> {
    /// Creates an idle divider drag state.
    #[must_use]
    pub const fn new() -> Self {
        Self { active: None }
    }

    /// Starts dragging divider `id` from `start_col` with the pane's `initial_width`.
    pub fn start(&mut self, id: Id, start_col: u16, initial_width: u16) {
        self.active = Some(ActiveDivider {
            id,
            start_col,
            initial_width,
            current_width: initial_width,
        });
    }

    /// Updates a left-anchored pane's width as the pointer moves to `cur_col`,
    /// clamped strictly to `[min_width, max_width]`.
    ///
    /// Dragging right increases width; dragging left decreases width.
    pub fn update(&mut self, cur_col: u16, min_width: u16, max_width: u16) -> Option<u16> {
        self.apply_delta(cur_col, min_width, max_width, false)
    }

    /// Updates a right-anchored pane's width (e.g. an inspector or thread sidecar),
    /// where dragging left increases width and dragging right decreases width.
    pub fn update_reversed(&mut self, cur_col: u16, min_width: u16, max_width: u16) -> Option<u16> {
        self.apply_delta(cur_col, min_width, max_width, true)
    }

    /// Completes the active drag and returns the final width, or `None` if idle.
    pub fn end(&mut self) -> Option<u16> {
        self.active.take().map(|a| a.current_width)
    }

    /// Cancels any active drag without returning a final width.
    pub fn cancel(&mut self) {
        self.active = None;
    }

    /// Returns `true` while a divider drag is in progress.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.active.is_some()
    }

    /// Returns the most recently computed width while dragging.
    #[must_use]
    pub fn current_width(&self) -> Option<u16> {
        self.active.as_ref().map(|a| a.current_width)
    }

    fn apply_delta(
        &mut self,
        cur_col: u16,
        min_width: u16,
        max_width: u16,
        reversed: bool,
    ) -> Option<u16> {
        let active = self.active.as_mut()?;
        let delta = if reversed {
            i32::from(active.start_col) - i32::from(cur_col)
        } else {
            i32::from(cur_col) - i32::from(active.start_col)
        };
        let lo = i32::from(min_width);
        let hi = i32::from(max_width.max(min_width));
        let next = (i32::from(active.initial_width) + delta).clamp(lo, hi);
        let next_u16 = u16::try_from(next).unwrap_or(min_width);
        active.current_width = next_u16;
        Some(next_u16)
    }
}

impl<Id: Copy + Eq> PaneDividerDrag<Id> {
    /// Returns the identifier of the divider currently being dragged, if any.
    #[must_use]
    pub fn active_id(&self) -> Option<Id> {
        self.active.map(|a| a.id)
    }
}

/// Builds a generous grab target [`Rect`] centered on a 1-cell vertical divider at column `x`.
///
/// With `pad = 1` this returns a 3-cell wide hit area (`x - 1 ..= x + 1`), saturating cleanly
/// at column `0` and `u16::MAX`.
#[must_use]
pub const fn divider_hit_rect(x: u16, y: u16, height: u16, pad: u16) -> Rect {
    let left = x.saturating_sub(pad);
    let right_exclusive = x.saturating_add(pad).saturating_add(1);
    let width = right_exclusive.saturating_sub(left);
    Rect::new(left, y, width, height)
}

#[cfg(test)]
mod tests {
    use ratatui_core::layout::Position;

    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum MyDivider {
        Sidebar,
        Inspector,
    }

    #[test]
    fn left_anchored_divider_drag_and_clamping() {
        let mut drag = PaneDividerDrag::<MyDivider>::new();
        assert!(!drag.is_dragging());
        assert_eq!(drag.active_id(), None);
        assert_eq!(drag.update(30, 16, 50), None);

        drag.start(MyDivider::Sidebar, 24, 24);
        assert!(drag.is_dragging());
        assert_eq!(drag.active_id(), Some(MyDivider::Sidebar));

        assert_eq!(drag.update(30, 16, 50), Some(30));
        assert_eq!(drag.update(100, 16, 50), Some(50));
        assert_eq!(drag.update(0, 16, 50), Some(16));
        assert_eq!(drag.current_width(), Some(16));
        assert_eq!(drag.end(), Some(16));
        assert!(!drag.is_dragging());
        assert_eq!(drag.end(), None);
    }

    #[test]
    fn right_anchored_divider_drag_reversed() {
        let mut drag = PaneDividerDrag::<MyDivider>::new();
        drag.start(MyDivider::Inspector, 80, 30);
        assert_eq!(drag.active_id(), Some(MyDivider::Inspector));
        // Dragging left widens the right-hand inspector.
        assert_eq!(drag.update_reversed(70, 20, 60), Some(40));
        // Dragging far right clamps to min_width.
        assert_eq!(drag.update_reversed(120, 20, 60), Some(20));
        assert_eq!(drag.end(), Some(20));

        // Default generic parameter (u8) also works out of the box.
        let mut default_drag = PaneDividerDrag::default();
        default_drag.start(1, 50, 20);
        assert_eq!(default_drag.update(55, 10, 40), Some(25));
        default_drag.cancel();
        assert!(!default_drag.is_dragging());
    }

    #[test]
    fn divider_hit_rect_handles_edges() {
        let r = divider_hit_rect(20, 2, 15, 1);
        assert_eq!(r, Rect::new(19, 2, 3, 15));
        assert!(r.contains(Position::new(19, 5)));
        assert!(r.contains(Position::new(20, 5)));
        assert!(r.contains(Position::new(21, 5)));
        assert!(!r.contains(Position::new(22, 5)));

        // Left screen edge does not underflow.
        assert_eq!(divider_hit_rect(0, 0, 10, 1), Rect::new(0, 0, 2, 10));
        // Zero pad yields exact 1-cell column.
        assert_eq!(divider_hit_rect(10, 1, 5, 0), Rect::new(10, 1, 1, 5));
    }
}
