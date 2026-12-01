//! Per-frame hit map for clickable inline URLs, wiki links, and `@mentions`.

use ratatui_core::layout::{Position, Rect};

/// Per-frame registry mapping rendered screen rectangles to link targets (URLs, URIs, mentions).
///
/// Entries are matched in reverse insertion order so later (topmost) widgets win when
/// rectangles overlap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkHitMap {
    entries: Vec<(Rect, String)>,
}

impl LinkHitMap {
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

    /// Registers a clickable rectangle for `url`. Empty rectangles are ignored.
    pub fn add(&mut self, rect: Rect, url: impl Into<String>) {
        if rect.width == 0 || rect.height == 0 {
            return;
        }
        self.entries.push((rect, url.into()));
    }

    /// Convenience helper registering a single-row horizontal span at `(x, row)` of `width` cells.
    pub fn add_span(&mut self, x: u16, row: u16, width: u16, url: impl Into<String>) {
        self.add(Rect::new(x, row, width, 1), url);
    }

    /// Returns the URL under `(col, row)`, preferring the most recently added match.
    #[must_use]
    pub fn hit(&self, col: u16, row: u16) -> Option<&str> {
        let pos = Position::new(col, row);
        self.entries
            .iter()
            .rev()
            .find(|(rect, _)| rect.contains(pos))
            .map(|(_, url)| url.as_str())
    }

    /// Returns the URL under `pos` (typically `hover.pos`), if any.
    #[must_use]
    pub fn hovered_url(&self, pos: Option<Position>) -> Option<&str> {
        pos.and_then(|p| self.hit(p.x, p.y))
    }

    /// Returns the number of registered link hit rectangles.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no link hit rectangles are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the underlying slice of `(Rect, String)` entries in insertion order.
    #[must_use]
    pub fn entries(&self) -> &[(Rect, String)] {
        &self.entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_hit_hover_and_topmost_precedence() {
        let mut links = LinkHitMap::with_capacity(4);
        assert!(links.is_empty());

        // Empty rects are ignored.
        links.add(Rect::new(0, 0, 0, 1), "https://ignored.example");
        assert!(links.is_empty());

        links.add_span(4, 2, 19, "https://example.com");
        links.add(Rect::new(10, 2, 5, 1), "https://override.example");
        assert_eq!(links.len(), 2);

        assert_eq!(links.hit(3, 2), None);
        assert_eq!(links.hit(4, 2), Some("https://example.com"));
        // Overlapping region resolves to the later (topmost) entry.
        assert_eq!(links.hit(12, 2), Some("https://override.example"));
        assert_eq!(
            links.hovered_url(Some(Position::new(22, 2))),
            Some("https://example.com")
        );
        assert_eq!(links.hovered_url(Some(Position::new(23, 2))), None);
        assert_eq!(links.hovered_url(None), None);

        links.clear();
        assert!(links.is_empty());
        assert_eq!(links.hit(4, 2), None);
    }
}
