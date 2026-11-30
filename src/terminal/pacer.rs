//! Frame pacing, dual-bounded event batching constants, hover-storm coalescing,
//! and deadline combination helpers for low-CPU TUI event loops.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{Event, MouseEvent, MouseEventKind};

/// Minimum interval between consecutive rendered frames (`10ms` / 100 FPS cap).
pub const FRAME_MIN_INTERVAL: Duration = Duration::from_millis(10);

/// Maximum wall-clock duration spent draining a single batch of queued input events (`16ms`).
pub const BATCH_TIME_CAP: Duration = Duration::from_millis(16);

/// Maximum number of input events processed in a single batch (`4096`).
pub const BATCH_EVENT_CAP: usize = 4096;

/// Caps frame rendering to a minimum interval (default [`FRAME_MIN_INTERVAL`], `10ms` / 100 FPS)
/// without introducing periodic timers when the UI is idle.
///
/// Before the first call to [`FramePacer::mark_rendered`], frames are immediately eligible to render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FramePacer {
    min_interval: Duration,
    last_render: Option<Instant>,
}

impl FramePacer {
    /// Creates a new [`FramePacer`] enforcing `min_interval` between renders.
    #[must_use]
    pub const fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last_render: None,
        }
    }

    /// Returns the configured minimum interval between consecutive frames.
    #[must_use]
    pub const fn min_interval(&self) -> Duration {
        self.min_interval
    }

    /// Records that a frame was rendered at `now`.
    pub fn mark_rendered(&mut self, now: Instant) {
        self.last_render = Some(now);
    }

    /// Returns `None` if a frame may be rendered immediately at `now`, or `Some(remaining)`
    /// indicating how long to wait until the minimum frame interval has elapsed.
    #[must_use]
    pub fn next_render_delay(&self, now: Instant) -> Option<Duration> {
        if self.min_interval.is_zero() {
            return None;
        }
        let last = self.last_render?;
        let elapsed = now.saturating_duration_since(last);
        self.min_interval
            .checked_sub(elapsed)
            .filter(|d| !d.is_zero())
    }

    /// Returns the earliest [`Instant`] at which the next frame may be rendered, or `None`
    /// if a frame may be rendered immediately at `now`.
    #[must_use]
    pub fn next_render_deadline(&self, now: Instant) -> Option<Instant> {
        self.next_render_delay(now).map(|delay| now + delay)
    }
}

impl Default for FramePacer {
    fn default() -> Self {
        Self::new(FRAME_MIN_INTERVAL)
    }
}

/// Pushes `ev` onto `batch`, collapsing consecutive [`MouseEventKind::Moved`] events in-place
/// so mouse hover storms never queue up stale coordinates while preserving clicks, drags,
/// scrolls, keys, resizes, and pastes as distinct events.
pub fn coalesce_pushed_event(batch: &mut Vec<Event>, ev: Event) {
    if matches!(
        ev,
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            ..
        })
    ) && matches!(
        batch.last(),
        Some(Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            ..
        }))
    ) {
        if let Some(last) = batch.last_mut() {
            *last = ev;
            return;
        }
    }
    batch.push(ev);
}

/// Returns the earlier of two optional [`Instant`] deadlines, suitable for combining a
/// conditional UI timer deadline with [`FramePacer::next_render_deadline`] inside an event loop.
#[must_use]
pub fn earliest_deadline(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton};

    use super::*;

    fn moved(column: u16, row: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }

    fn down(column: u16, row: u16) -> Event {
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        })
    }

    #[test]
    fn constants_match_dual_bounded_spec() {
        assert_eq!(FRAME_MIN_INTERVAL, Duration::from_millis(10));
        assert_eq!(BATCH_TIME_CAP, Duration::from_millis(16));
        assert_eq!(BATCH_EVENT_CAP, 4096);
    }

    #[test]
    fn frame_pacer_ready_before_first_render_then_enforces_min_interval() {
        let mut pacer = FramePacer::default();
        assert_eq!(pacer.min_interval(), FRAME_MIN_INTERVAL);

        let t0 = Instant::now();
        assert_eq!(pacer.next_render_delay(t0), None);
        assert_eq!(pacer.next_render_deadline(t0), None);

        pacer.mark_rendered(t0);

        // Immediately after render: full 10ms remaining.
        assert_eq!(pacer.next_render_delay(t0), Some(Duration::from_millis(10)));
        assert_eq!(
            pacer.next_render_deadline(t0),
            Some(t0 + Duration::from_millis(10))
        );

        // 4ms later: 6ms remaining.
        let t4 = t0 + Duration::from_millis(4);
        assert_eq!(pacer.next_render_delay(t4), Some(Duration::from_millis(6)));
        assert_eq!(
            pacer.next_render_deadline(t4),
            Some(t0 + Duration::from_millis(10))
        );

        // Exactly at 10ms and past 10ms: ready immediately.
        let t10 = t0 + Duration::from_millis(10);
        assert_eq!(pacer.next_render_delay(t10), None);
        assert_eq!(pacer.next_render_deadline(t10), None);

        let t25 = t0 + Duration::from_millis(25);
        assert_eq!(pacer.next_render_delay(t25), None);
        assert_eq!(pacer.next_render_deadline(t25), None);

        // Zero-interval pacer is always ready immediately.
        let mut uncapped = FramePacer::new(Duration::ZERO);
        uncapped.mark_rendered(t0);
        assert_eq!(uncapped.next_render_delay(t0), None);
        assert_eq!(uncapped.next_render_deadline(t0), None);
    }

    #[test]
    fn earliest_deadline_handles_all_option_combinations() {
        let base = Instant::now();
        let earlier = base + Duration::from_millis(5);
        let later = base + Duration::from_millis(20);

        assert_eq!(earliest_deadline(None, None), None);
        assert_eq!(earliest_deadline(Some(earlier), None), Some(earlier));
        assert_eq!(earliest_deadline(None, Some(later)), Some(later));
        assert_eq!(earliest_deadline(Some(earlier), Some(later)), Some(earlier));
        assert_eq!(earliest_deadline(Some(later), Some(earlier)), Some(earlier));
        assert_eq!(
            earliest_deadline(Some(earlier), Some(earlier)),
            Some(earlier)
        );
    }

    #[test]
    fn coalesce_pushed_event_collapses_consecutive_moves_only() {
        let mut batch = Vec::new();
        coalesce_pushed_event(&mut batch, moved(1, 2));
        coalesce_pushed_event(&mut batch, moved(3, 4));
        coalesce_pushed_event(&mut batch, moved(5, 6));
        assert_eq!(batch, vec![moved(5, 6)]);

        // Click, key, and resize stay distinct and break move coalescing.
        let click = down(5, 6);
        let key = Event::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        let resize1 = Event::Resize(80, 24);
        let resize2 = Event::Resize(100, 30);

        coalesce_pushed_event(&mut batch, click.clone());
        coalesce_pushed_event(&mut batch, moved(7, 8));
        coalesce_pushed_event(&mut batch, moved(9, 10));
        coalesce_pushed_event(&mut batch, key.clone());
        coalesce_pushed_event(&mut batch, resize1.clone());
        coalesce_pushed_event(&mut batch, resize2.clone());

        assert_eq!(
            batch,
            vec![moved(5, 6), click, moved(9, 10), key, resize1, resize2]
        );
    }
}
