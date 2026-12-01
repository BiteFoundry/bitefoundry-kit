//! Generic per-frame screen rectangle hit map with topmost (z-order) precedence.

use ratatui_core::layout::{Position, Rect};

/// Per-frame registry mapping rendered screen rectangles to arbitrary hit targets `T`.
///
/// Entries are queried in reverse insertion order so later (topmost / last-painted)
/// widgets win when rectangles overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitMap<T> {
    entries: Vec<(Rect, T)>,
}

impl<T> Default for HitMap<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> HitMap<T> {
    /// Creates an empty hit map.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Creates an empty hit map with pre-allocated capacity.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
        }
    }

    /// Clears all entries at the start of a new frame while retaining allocated capacity.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Returns `true` when no hit rectangles are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the number of registered hit rectangles.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Registers a clickable rectangle for `target`. Zero-area rectangles are ignored.
    pub fn push(&mut self, rect: Rect, target: T) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        self.entries.push((rect, target));
    }

    /// Convenience helper registering a single-row horizontal span at `(x, y)` of `width` cells.
    pub fn add_line(&mut self, x: u16, y: u16, width: u16, target: T) {
        self.push(Rect::new(x, y, width, 1), target);
    }

    /// Returns the topmost (`Copy`) target containing `(col, row)`, if any.
    #[must_use]
    pub fn hit(&self, col: u16, row: u16) -> Option<T>
    where
        T: Copy,
    {
        self.hit_ref(col, row).copied()
    }

    /// Returns a reference to the topmost target containing `(col, row)`, if any.
    #[must_use]
    pub fn hit_ref(&self, col: u16, row: u16) -> Option<&T> {
        let pos = Position::new(col, row);
        self.entries
            .iter()
            .rev()
            .find(|(rect, _)| rect.contains(pos))
            .map(|(_, target)| target)
    }

    /// Returns the bounding rectangle of the topmost registered target matching `pred`.
    #[must_use]
    pub fn find_rect<F: Fn(&T) -> bool>(&self, pred: F) -> Option<Rect> {
        self.entries
            .iter()
            .rev()
            .find(|(_, target)| pred(target))
            .map(|(rect, _)| *rect)
    }

    /// Returns the underlying slice of `(Rect, T)` entries in insertion order.
    #[must_use]
    pub fn entries(&self) -> &[(Rect, T)] {
        &self.entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Target {
        Background,
        Row(usize),
        ModalButton,
    }

    #[test]
    fn z_order_last_painted_wins() {
        let mut map = HitMap::<Target>::default();
        assert!(map.is_empty());

        map.push(Rect::new(0, 0, 40, 20), Target::Background);
        map.add_line(2, 5, 20, Target::Row(3));
        map.push(Rect::new(10, 4, 8, 3), Target::ModalButton);

        assert_eq!(map.len(), 3);
        // Background outside row & modal.
        assert_eq!(map.hit(1, 1), Some(Target::Background));
        // Row outside modal.
        assert_eq!(map.hit(5, 5), Some(Target::Row(3)));
        // Overlapping area resolves to the last-pushed (topmost) modal button.
        assert_eq!(map.hit(12, 5), Some(Target::ModalButton));
        assert_eq!(map.hit_ref(12, 5), Some(&Target::ModalButton));

        // Non-Copy targets work via hit_ref.
        let mut owned = HitMap::<String>::with_capacity(2);
        owned.push(Rect::new(0, 0, 10, 2), String::from("bottom"));
        owned.push(Rect::new(3, 0, 4, 2), String::from("top"));
        assert_eq!(owned.hit_ref(1, 0).map(String::as_str), Some("bottom"));
        assert_eq!(owned.hit_ref(4, 1).map(String::as_str), Some("top"));
    }

    #[test]
    fn zero_area_rects_are_ignored() {
        let mut map = HitMap::new();
        map.push(Rect::new(5, 5, 0, 4), Target::Background);
        map.push(Rect::new(5, 5, 4, 0), Target::Background);
        map.push(Rect::new(5, 5, 0, 0), Target::Background);
        map.add_line(5, 5, 0, Target::Row(0));

        assert!(map.is_empty());
        assert_eq!(map.len(), 0);
        assert_eq!(map.hit(5, 5), None);
    }

    #[test]
    fn find_rect_matches_predicate_and_prefers_topmost() {
        let mut map = HitMap::new();
        let first = Rect::new(0, 2, 10, 1);
        let updated = Rect::new(4, 2, 12, 1);
        map.push(first, Target::Row(1));
        map.push(Rect::new(0, 3, 10, 1), Target::Row(2));
        map.push(updated, Target::Row(1));

        assert_eq!(map.find_rect(|t| *t == Target::Row(1)), Some(updated));
        assert_eq!(
            map.find_rect(|t| matches!(t, Target::Row(2))),
            Some(Rect::new(0, 3, 10, 1))
        );
        assert_eq!(map.find_rect(|t| *t == Target::ModalButton), None);
    }

    #[test]
    fn out_of_bounds_and_clear() {
        let mut map = HitMap::new();
        map.push(Rect::new(10, 5, 6, 3), Target::ModalButton);

        // Exact edges: x in 10..16, y in 5..8.
        assert_eq!(map.hit(9, 5), None);
        assert_eq!(map.hit(10, 4), None);
        assert_eq!(map.hit(10, 5), Some(Target::ModalButton));
        assert_eq!(map.hit(15, 7), Some(Target::ModalButton));
        assert_eq!(map.hit(16, 7), None);
        assert_eq!(map.hit(15, 8), None);
        assert_eq!(map.hit(u16::MAX, u16::MAX), None);

        assert_eq!(map.entries().len(), 1);
        map.clear();
        assert!(map.is_empty());
        assert_eq!(map.hit(10, 5), None);
    }
}
