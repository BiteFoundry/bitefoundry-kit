//! Pointer hover state with frame coalescing and VT mouse capture escape sequences.

use std::io;

use ratatui_core::layout::{Position, Rect};

use crate::hitmap::HitMap;

/// VT DECSET sequence enabling X10 clicks (`?1000h`), button-motion drag (`?1002h`),
/// and SGR extended coordinates (`?1006h`).
pub const VT_ENABLE_MOUSE_SGR: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1006h";

/// VT DECSET sequence enabling X10 clicks (`?1000h`), button-motion drag (`?1002h`),
/// any-event hover motion (`?1003h`), and SGR extended coordinates (`?1006h`).
pub const VT_ENABLE_MOUSE_ANY: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h";

/// VT DECRST sequence disabling any-event (`?1003l`), button-motion (`?1002l`),
/// X10 clicks (`?1000l`), and SGR mouse reporting (`?1006l`).
pub const VT_DISABLE_MOUSE: &str = "\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?1006l";

/// Writes [`VT_ENABLE_MOUSE_SGR`] to `writer` and flushes.
pub fn write_enable_mouse_sgr(writer: &mut impl io::Write) -> io::Result<()> {
    writer.write_all(VT_ENABLE_MOUSE_SGR.as_bytes())?;
    writer.flush()
}

/// Writes [`VT_ENABLE_MOUSE_ANY`] to `writer` and flushes.
pub fn write_enable_mouse_any(writer: &mut impl io::Write) -> io::Result<()> {
    writer.write_all(VT_ENABLE_MOUSE_ANY.as_bytes())?;
    writer.flush()
}

/// Writes [`VT_DISABLE_MOUSE`] to `writer` and flushes.
pub fn write_disable_mouse(writer: &mut impl io::Write) -> io::Result<()> {
    writer.write_all(VT_DISABLE_MOUSE.as_bytes())?;
    writer.flush()
}

/// Tracks the pointer hover position (with change detection for event coalescing)
/// and whether terminal mouse capture is currently enabled (e.g. toggled via `Alt+M`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverState {
    /// Current pointer cell position, if known and inside the viewport.
    pub pos: Option<Position>,
    /// Whether mouse capture is currently enabled (`true` by default).
    pub capture_enabled: bool,
}

impl Default for HoverState {
    fn default() -> Self {
        Self::new()
    }
}

impl HoverState {
    /// Creates a new hover state with no hover position and mouse capture enabled.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pos: None,
            capture_enabled: true,
        }
    }

    /// Updates the hovered position, returning `true` only if the position changed.
    ///
    /// Use the return value to skip redundant re-renders when consecutive `Moved` events
    /// report the same terminal cell.
    pub fn set_pos(&mut self, pos: Option<Position>) -> bool {
        if self.pos == pos {
            return false;
        }
        self.pos = pos;
        true
    }

    /// Updates the hovered position from raw `(col, row)` coordinates, returning `true` only
    /// when the pointer moved onto a different `hitmap` target (or onto / off of one).
    ///
    /// Use this instead of [`Self::set_pos`] to skip re-renders while the pointer moves
    /// between cells of the same row, button, or empty area.
    pub fn set_pos_changed_target<T: PartialEq>(
        &mut self,
        pos: Option<(u16, u16)>,
        hitmap: &HitMap<T>,
    ) -> bool {
        let pos = pos.map(|(col, row)| Position::new(col, row));
        let target = |at: Option<Position>| at.and_then(|p| hitmap.hit_ref(p.x, p.y));
        let changed = target(self.pos) != target(pos);
        self.pos = pos;
        changed
    }

    /// Convenience wrapper around [`Self::set_pos`] taking raw `(col, row)` coordinates.
    pub fn set_coords(&mut self, col: u16, row: u16) -> bool {
        self.set_pos(Some(Position::new(col, row)))
    }

    /// Clears the hovered position, returning `true` if one was previously set.
    pub fn clear(&mut self) -> bool {
        self.set_pos(None)
    }

    /// Toggles [`Self::capture_enabled`] and returns the new value.
    ///
    /// Disabling mouse capture clears [`Self::pos`] so stale hover highlights do not linger
    /// while the user interacts with the host terminal's native selection.
    pub fn toggle_capture(&mut self) -> bool {
        self.capture_enabled = !self.capture_enabled;
        if !self.capture_enabled {
            self.pos = None;
        }
        self.capture_enabled
    }

    /// Returns `true` if mouse capture is enabled and the pointer is currently inside `rect`.
    #[must_use]
    pub fn is_hovered(&self, rect: Rect) -> bool {
        self.capture_enabled && self.pos.is_some_and(|p| rect.contains(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_identical_hover_positions() {
        let mut hover = HoverState::new();
        assert!(hover.capture_enabled);
        assert!(!hover.set_pos(None));

        let p1 = Position::new(12, 4);
        assert!(hover.set_pos(Some(p1)));
        assert!(!hover.set_pos(Some(p1)));
        assert!(!hover.set_coords(12, 4));
        assert!(hover.set_coords(13, 4));
        assert!(hover.clear());
        assert!(!hover.clear());
    }

    #[test]
    fn set_pos_changed_target_reports_only_target_changes() {
        let mut hits = HitMap::new();
        hits.add_line(0, 0, 10, "row-0");
        hits.add_line(0, 1, 10, "row-1");
        let mut hover = HoverState::new();

        // Entering a target, then moving inside it.
        assert!(hover.set_pos_changed_target(Some((2, 0)), &hits));
        assert!(!hover.set_pos_changed_target(Some((7, 0)), &hits));
        assert_eq!(hover.pos, Some(Position::new(7, 0)));
        // Crossing to another target, then out to empty space and around inside it.
        assert!(hover.set_pos_changed_target(Some((7, 1)), &hits));
        assert!(hover.set_pos_changed_target(Some((7, 5)), &hits));
        assert!(!hover.set_pos_changed_target(Some((8, 6)), &hits));
        assert!(!hover.set_pos_changed_target(None, &hits));
        assert_eq!(hover.pos, None);
    }

    #[test]
    fn toggle_capture_clears_stale_hover() {
        let mut hover = HoverState::default();
        let rect = Rect::new(5, 5, 10, 2);
        hover.set_coords(7, 5);
        assert!(hover.is_hovered(rect));

        assert!(!hover.toggle_capture());
        assert_eq!(hover.pos, None);
        assert!(!hover.is_hovered(rect));

        assert!(hover.toggle_capture());
        assert!(hover.capture_enabled);
    }

    #[test]
    fn vt_constants_and_writers_match_expected_sequences() {
        let mut out = Vec::new();
        write_enable_mouse_sgr(&mut out).ok();
        assert_eq!(out, VT_ENABLE_MOUSE_SGR.as_bytes());

        out.clear();
        write_enable_mouse_any(&mut out).ok();
        assert_eq!(out, VT_ENABLE_MOUSE_ANY.as_bytes());
        assert!(VT_ENABLE_MOUSE_ANY.contains("\x1b[?1003h"));

        out.clear();
        write_disable_mouse(&mut out).ok();
        assert_eq!(out, VT_DISABLE_MOUSE.as_bytes());
        assert!(VT_DISABLE_MOUSE.contains("\x1b[?1003l"));
    }
}
