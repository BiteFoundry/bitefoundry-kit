//! Time- and distance-bounded multi-click tracking (`Single`, `Double`, `Triple`).

use std::time::{Duration, Instant};

use ratatui_core::layout::Position;

/// Default maximum interval between consecutive clicks in a multi-click sequence.
pub const DEFAULT_CLICK_WINDOW: Duration = Duration::from_millis(450);

/// Default maximum horizontal cell delta tolerated between consecutive clicks.
pub const DEFAULT_MAX_COL_DELTA: u16 = 1;

/// Default maximum vertical cell delta tolerated between consecutive clicks.
pub const DEFAULT_MAX_ROW_DELTA: u16 = 0;

/// Classification of a left-button click event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClickKind {
    /// A single click (or the start of a new streak after a triple click).
    Single,
    /// Two rapid clicks within the configured window and jitter tolerance.
    Double,
    /// Three rapid clicks within the configured window and jitter tolerance.
    Triple,
}

impl ClickKind {
    /// Returns `true` if this is a double click.
    #[must_use]
    pub const fn is_double(self) -> bool {
        matches!(self, Self::Double)
    }

    /// Returns `true` if this is a triple click.
    #[must_use]
    pub const fn is_triple(self) -> bool {
        matches!(self, Self::Triple)
    }

    /// Returns the numeric click count (`1`, `2`, or `3`).
    #[must_use]
    pub const fn count(self) -> u8 {
        match self {
            Self::Single => 1,
            Self::Double => 2,
            Self::Triple => 3,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct LastClick {
    pos: Position,
    at: Instant,
    streak: u8,
}

/// Tracks consecutive mouse clicks to distinguish single, double, and triple clicks.
///
/// Defaults to a 450ms window with `±1` column and `0` row jitter tolerance so minor
/// hand movement on a terminal cell grid never breaks double-clicks.
#[derive(Debug, Clone)]
pub struct ClickTracker {
    window: Duration,
    max_col_delta: u16,
    max_row_delta: u16,
    last: Option<LastClick>,
}

impl Default for ClickTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ClickTracker {
    /// Creates a tracker with the default 450ms window and `±1` col / `0` row tolerance.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            window: DEFAULT_CLICK_WINDOW,
            max_col_delta: DEFAULT_MAX_COL_DELTA,
            max_row_delta: DEFAULT_MAX_ROW_DELTA,
            last: None,
        }
    }

    /// Creates a tracker with a custom multi-click time window and default jitter tolerance.
    #[must_use]
    pub const fn with_window(window: Duration) -> Self {
        Self {
            window,
            max_col_delta: DEFAULT_MAX_COL_DELTA,
            max_row_delta: DEFAULT_MAX_ROW_DELTA,
            last: None,
        }
    }

    /// Configures the allowed column and row jitter between consecutive clicks.
    #[must_use]
    pub const fn with_tolerance(mut self, max_col_delta: u16, max_row_delta: u16) -> Self {
        self.max_col_delta = max_col_delta;
        self.max_row_delta = max_row_delta;
        self
    }

    /// Returns the configured multi-click window.
    #[must_use]
    pub const fn window(&self) -> Duration {
        self.window
    }

    /// Returns the configured horizontal jitter tolerance in cells.
    #[must_use]
    pub const fn max_col_delta(&self) -> u16 {
        self.max_col_delta
    }

    /// Returns the configured vertical jitter tolerance in cells.
    #[must_use]
    pub const fn max_row_delta(&self) -> u16 {
        self.max_row_delta
    }

    /// Records a click at `pos` with an explicit timestamp (ideal for deterministic tests).
    ///
    /// A fourth rapid click wraps cleanly back to [`ClickKind::Single`].
    pub fn record_at(&mut self, pos: Position, now: Instant) -> ClickKind {
        let next_streak = match self.last {
            Some(prev) if self.is_continuation(prev, pos, now) => match prev.streak {
                1 => 2,
                2 => 3,
                _ => 1,
            },
            _ => 1,
        };

        self.last = Some(LastClick {
            pos,
            at: now,
            streak: next_streak,
        });

        match next_streak {
            2 => ClickKind::Double,
            3 => ClickKind::Triple,
            _ => ClickKind::Single,
        }
    }

    /// Records a click at `pos` using `Instant::now()`.
    pub fn record(&mut self, pos: Position) -> ClickKind {
        self.record_at(pos, Instant::now())
    }

    /// Clears the stored click history so the next click is guaranteed to be [`ClickKind::Single`].
    pub fn reset(&mut self) {
        self.last = None;
    }

    fn is_continuation(&self, prev: LastClick, pos: Position, now: Instant) -> bool {
        let Some(elapsed) = now.checked_duration_since(prev.at) else {
            return false;
        };
        elapsed <= self.window
            && pos.x.abs_diff(prev.pos.x) <= self.max_col_delta
            && pos.y.abs_diff(prev.pos.y) <= self.max_row_delta
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_double_triple_and_wrap() {
        let mut tracker = ClickTracker::new();
        let t0 = Instant::now();
        let p = Position::new(10, 5);

        assert_eq!(tracker.record_at(p, t0), ClickKind::Single);
        assert_eq!(
            tracker.record_at(p, t0 + Duration::from_millis(200)),
            ClickKind::Double
        );
        assert_eq!(
            tracker.record_at(p, t0 + Duration::from_millis(400)),
            ClickKind::Triple
        );
        // Fourth click starts a fresh streak.
        assert_eq!(
            tracker.record_at(p, t0 + Duration::from_millis(500)),
            ClickKind::Single
        );
        assert_eq!(
            tracker.record_at(p, t0 + Duration::from_millis(650)),
            ClickKind::Double
        );
    }

    #[test]
    fn exact_450ms_boundary() {
        let mut tracker = ClickTracker::new();
        let t0 = Instant::now();
        let p = Position::new(4, 2);

        assert_eq!(tracker.record_at(p, t0), ClickKind::Single);
        assert_eq!(
            tracker.record_at(p, t0 + Duration::from_millis(450)),
            ClickKind::Double
        );
        // 451ms after the previous click resets to Single.
        assert_eq!(
            tracker.record_at(p, t0 + Duration::from_millis(901)),
            ClickKind::Single
        );
    }

    #[test]
    fn jitter_tolerance_default_and_custom() {
        let mut tracker = ClickTracker::new();
        let t0 = Instant::now();

        assert_eq!(
            tracker.record_at(Position::new(10, 3), t0),
            ClickKind::Single
        );
        // ±1 col on same row counts as Double.
        assert_eq!(
            tracker.record_at(Position::new(11, 3), t0 + Duration::from_millis(100)),
            ClickKind::Double
        );
        // 2 cols away breaks the streak.
        assert_eq!(
            tracker.record_at(Position::new(13, 3), t0 + Duration::from_millis(200)),
            ClickKind::Single
        );
        // Different row breaks the streak under default row delta = 0.
        assert_eq!(
            tracker.record_at(Position::new(13, 4), t0 + Duration::from_millis(250)),
            ClickKind::Single
        );

        let mut loose = ClickTracker::with_window(Duration::from_millis(300)).with_tolerance(2, 1);
        assert_eq!(loose.record_at(Position::new(5, 5), t0), ClickKind::Single);
        assert_eq!(
            loose.record_at(Position::new(7, 6), t0 + Duration::from_millis(100)),
            ClickKind::Double
        );
    }

    #[test]
    fn reset_and_monotonic_regression_safety() {
        let mut tracker = ClickTracker::new();
        let t0 = Instant::now();
        let p = Position::new(2, 2);

        assert_eq!(tracker.record_at(p, t0), ClickKind::Single);
        tracker.reset();
        assert_eq!(
            tracker.record_at(p, t0 + Duration::from_millis(50)),
            ClickKind::Single
        );
        // Out-of-order timestamp never panics and resets to Single.
        let earlier = t0.checked_sub(Duration::from_millis(10)).unwrap_or(t0);
        if earlier < t0 {
            assert_eq!(tracker.record_at(p, earlier), ClickKind::Single);
        }
    }

    #[test]
    fn click_kind_helpers() {
        assert_eq!(ClickKind::Single.count(), 1);
        assert!(!ClickKind::Single.is_double());
        assert!(!ClickKind::Single.is_triple());
        assert_eq!(ClickKind::Double.count(), 2);
        assert!(ClickKind::Double.is_double());
        assert_eq!(ClickKind::Triple.count(), 3);
        assert!(ClickKind::Triple.is_triple());
    }
}
