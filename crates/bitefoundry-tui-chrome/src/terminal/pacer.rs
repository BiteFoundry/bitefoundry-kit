//! Frame pacing, dual-bounded event batching constants, hover-storm coalescing,
//! hitmap-aware synchronous event backlog draining, and deadline combination helpers
//! for low-CPU TUI event loops.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{Event, MouseEvent, MouseEventKind};

use super::PasteBurstDetector;

/// Minimum interval between consecutive rendered frames (`16ms` / ~60 FPS cap).
pub const FRAME_MIN_INTERVAL: Duration = Duration::from_millis(16);

/// Maximum wall-clock duration spent draining a single batch of queued input events (`16ms`).
pub const BATCH_TIME_CAP: Duration = Duration::from_millis(16);

/// Maximum number of input events processed in a single batch (`4096`).
pub const BATCH_EVENT_CAP: usize = 4096;

/// Caps frame rendering to a minimum interval (default [`FRAME_MIN_INTERVAL`], `16ms` / ~60 FPS)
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

/// Returns `true` when `ev` can invalidate screen layout or mouse hit-test geometry
/// (`Resize`, mouse button `Down`, or any mouse wheel scroll, vertical or horizontal).
///
/// Event loops should redraw and rebuild their hitmap after processing a hitmap-invalidating
/// event before resolving subsequent pointer events.
#[must_use]
pub fn event_invalidates_hitmap(ev: &Event) -> bool {
    matches!(
        ev,
        Event::Resize(_, _)
            | Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(_)
                    | MouseEventKind::ScrollUp
                    | MouseEventKind::ScrollDown
                    | MouseEventKind::ScrollLeft
                    | MouseEventKind::ScrollRight,
                ..
            })
    )
}

fn is_paste_boundary_event(ev: &Event) -> bool {
    match ev {
        Event::Paste(_) => true,
        Event::Key(k) => PasteBurstDetector::is_candidate_key(k),
        _ => false,
    }
}

/// Unprocessed events after which a queued `Drag` may belong to a new, unconfirmed drag.
fn breaks_drag_continuity(ev: &Event) -> bool {
    matches!(
        ev,
        Event::Key(_)
            | Event::Paste(_)
            | Event::FocusLost
            | Event::Resize(_, _)
            | Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(_) | MouseEventKind::Up(_),
                ..
            })
    )
}

/// Returns `true` when `ev` may overwrite the last of the `queued` events (oldest first).
/// The continuity scan runs only for an active same-button, same-modifier `Drag` pair.
fn replaces_last_interactive<'a>(
    mut queued: impl DoubleEndedIterator<Item = &'a Event>,
    ev: &Event,
    drag_active: bool,
) -> bool {
    match (queued.next_back(), ev) {
        (Some(Event::Resize(_, _)), Event::Resize(_, _)) => true,
        (Some(Event::Mouse(last)), Event::Mouse(next)) => match (last.kind, next.kind) {
            (MouseEventKind::Moved, MouseEventKind::Moved) => true,
            (MouseEventKind::Drag(a), MouseEventKind::Drag(b)) => {
                drag_active
                    && a == b
                    && last.modifiers == next.modifiers
                    && !queued.any(breaks_drag_continuity)
            }
            _ => false,
        },
        _ => false,
    }
}

/// Like [`coalesce_pushed_event`], but also collapses consecutive `Resize` events and, when
/// `drag_active` (the drag already crossed its activation threshold), consecutive `Drag`
/// events with the same button and modifiers unless `batch` still holds an unprocessed
/// `Down`/`Up`/`Key`/`Paste`/`FocusLost`/`Resize` that may start a new, unconfirmed drag.
pub fn coalesce_pushed_event_interactive(batch: &mut Vec<Event>, ev: Event, drag_active: bool) {
    let merge = replaces_last_interactive(batch.iter(), &ev, drag_active);
    match batch.last_mut() {
        Some(last) if merge => *last = ev,
        _ => batch.push(ev),
    }
}

/// Synchronous, zero-`tokio` terminal event backlog with hover-storm coalescing and
/// hitmap/paste-boundary-aware dual-bounded batch draining.
#[derive(Debug, Default, Clone)]
pub struct TermEventBacklog {
    queue: VecDeque<Event>,
}

impl TermEventBacklog {
    /// Creates an empty [`TermEventBacklog`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            queue: VecDeque::new(),
        }
    }

    /// Pushes `ev` onto the back of the backlog, collapsing consecutive
    /// [`MouseEventKind::Moved`] events in-place.
    pub fn push(&mut self, ev: Event) {
        if matches!(
            ev,
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                ..
            })
        ) && matches!(
            self.queue.back(),
            Some(Event::Mouse(MouseEvent {
                kind: MouseEventKind::Moved,
                ..
            }))
        ) {
            if let Some(last) = self.queue.back_mut() {
                *last = ev;
                return;
            }
        }
        self.queue.push_back(ev);
    }

    /// Pushes `ev` onto the back of the backlog using the
    /// [`coalesce_pushed_event_interactive`] rules.
    pub fn push_interactive(&mut self, ev: Event, drag_active: bool) {
        let merge = replaces_last_interactive(self.queue.iter(), &ev, drag_active);
        match self.queue.back_mut() {
            Some(last) if merge => *last = ev,
            _ => self.queue.push_back(ev),
        }
    }

    /// Pops the next queued event from the front of the backlog.
    pub fn pop(&mut self) -> Option<Event> {
        self.queue.pop_front()
    }

    /// Peeks at the next queued event without removing it.
    #[must_use]
    pub fn peek(&self) -> Option<&Event> {
        self.queue.front()
    }

    /// Returns the number of queued events.
    #[must_use]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Returns `true` when the backlog is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Clears all queued events.
    pub fn clear(&mut self) {
        self.queue.clear();
    }

    /// Drains a dual-bounded batch of events (capped by `max_events` and `max_time`),
    /// coalescing consecutive mouse hover moves via [`coalesce_pushed_event`] and stopping
    /// cleanly on hitmap-invalidating events ([`event_invalidates_hitmap`]) and paste/burst
    /// candidate keys so callers can redraw or run [`PasteBurstDetector`] without losing order.
    pub fn drain_batch(&mut self, max_events: usize, max_time: Duration) -> Vec<Event> {
        if max_events == 0 || self.queue.is_empty() {
            return Vec::new();
        }
        let started = Instant::now();
        let mut batch = Vec::with_capacity(self.queue.len().min(max_events).min(64));
        let mut pulled = 0usize;

        while pulled < max_events {
            if pulled > 0 && started.elapsed() >= max_time {
                break;
            }
            if !batch.is_empty() && self.queue.front().is_some_and(is_paste_boundary_event) {
                break;
            }
            let Some(ev) = self.queue.pop_front() else {
                break;
            };
            pulled += 1;
            let stop_after = event_invalidates_hitmap(&ev) || is_paste_boundary_event(&ev);
            coalesce_pushed_event(&mut batch, ev);
            if stop_after {
                break;
            }
        }

        batch
    }

    /// Like [`TermEventBacklog::drain_batch`], but coalesces via
    /// [`coalesce_pushed_event_interactive`] and also stops after a mouse `Up` so callers can
    /// rebuild their hitmap (and drag state) before resolving later pointer events.
    pub fn drain_batch_interactive(
        &mut self,
        max_events: usize,
        max_time: Duration,
        drag_active: bool,
    ) -> Vec<Event> {
        if max_events == 0 || self.queue.is_empty() {
            return Vec::new();
        }
        let started = Instant::now();
        let mut batch = Vec::with_capacity(self.queue.len().min(max_events).min(64));
        let mut pulled = 0usize;

        while pulled < max_events {
            if pulled > 0 && started.elapsed() >= max_time {
                break;
            }
            if !batch.is_empty() && self.queue.front().is_some_and(is_paste_boundary_event) {
                break;
            }
            let Some(ev) = self.queue.pop_front() else {
                break;
            };
            pulled += 1;
            let stop_after = event_invalidates_hitmap(&ev)
                || is_paste_boundary_event(&ev)
                || matches!(
                    ev,
                    Event::Mouse(MouseEvent {
                        kind: MouseEventKind::Up(_),
                        ..
                    })
                );
            coalesce_pushed_event_interactive(&mut batch, ev, drag_active);
            if stop_after {
                break;
            }
        }

        batch
    }
}

/// Computes the earliest event-loop wakeup deadline across spinner animation, toast expiry,
/// leader-chord timeout, frame pacer delay, and an optional app-specific timer.
///
/// Returns `None` when nothing is scheduled so the event loop can sleep with 0.0% idle CPU.
#[must_use]
pub fn next_loop_deadline(
    spinner_active: bool,
    spinner_interval: Duration,
    toasts_expiry: Option<Instant>,
    leader_expiry: Option<Instant>,
    pacer_deadline: Option<Instant>,
    extra_deadline: Option<Instant>,
    now: Instant,
) -> Option<Instant> {
    let spinner = (spinner_active && !spinner_interval.is_zero())
        .then(|| now.checked_add(spinner_interval).unwrap_or(now));
    [
        spinner,
        toasts_expiry,
        leader_expiry,
        pacer_deadline,
        extra_deadline,
    ]
    .into_iter()
    .fold(None, earliest_deadline)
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
        assert_eq!(FRAME_MIN_INTERVAL, Duration::from_millis(16));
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

        // Immediately after render: full 16ms remaining.
        assert_eq!(pacer.next_render_delay(t0), Some(Duration::from_millis(16)));
        assert_eq!(
            pacer.next_render_deadline(t0),
            Some(t0 + Duration::from_millis(16))
        );

        // 4ms later: 12ms remaining.
        let t4 = t0 + Duration::from_millis(4);
        assert_eq!(pacer.next_render_delay(t4), Some(Duration::from_millis(12)));
        assert_eq!(
            pacer.next_render_deadline(t4),
            Some(t0 + Duration::from_millis(16))
        );

        // Exactly at 16ms and past 16ms: ready immediately.
        let t16 = t0 + Duration::from_millis(16);
        assert_eq!(pacer.next_render_delay(t16), None);
        assert_eq!(pacer.next_render_deadline(t16), None);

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

    #[test]
    fn event_invalidates_hitmap_matches_resize_click_and_scroll_only() {
        assert!(event_invalidates_hitmap(&Event::Resize(100, 40)));
        assert!(event_invalidates_hitmap(&down(10, 5)));
        assert!(event_invalidates_hitmap(&Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        })));
        assert!(event_invalidates_hitmap(&Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        })));

        assert!(!event_invalidates_hitmap(&moved(1, 2)));
        assert!(!event_invalidates_hitmap(&Event::FocusGained));
        assert!(!event_invalidates_hitmap(&Event::Key(KeyEvent::new(
            KeyCode::Esc,
            KeyModifiers::NONE,
        ))));
    }

    #[test]
    fn term_event_backlog_coalesces_moves_and_stops_on_hitmap_and_paste_boundaries() {
        let mut backlog = TermEventBacklog::new();
        assert!(backlog.is_empty());

        // Consecutive moves coalesce on push.
        backlog.push(moved(1, 1));
        backlog.push(moved(2, 2));
        assert_eq!(backlog.len(), 1);
        backlog.push(down(3, 3));
        backlog.push(down(4, 4));
        backlog.push(Event::Key(KeyEvent::new(
            KeyCode::Char('a'),
            KeyModifiers::NONE,
        )));
        backlog.push(Event::Key(KeyEvent::new(
            KeyCode::Char('b'),
            KeyModifiers::NONE,
        )));

        // First drain includes coalesced move + first Down, then stops because Down invalidates hitmap.
        let b1 = backlog.drain_batch(BATCH_EVENT_CAP, BATCH_TIME_CAP);
        assert_eq!(b1, vec![moved(2, 2), down(3, 3)]);
        assert_eq!(backlog.len(), 3);

        // Second drain stops after second Down.
        let b2 = backlog.drain_batch(BATCH_EVENT_CAP, BATCH_TIME_CAP);
        assert_eq!(b2, vec![down(4, 4)]);
        assert_eq!(backlog.len(), 2);

        // Third drain pulls paste-candidate key 'a' alone and stops so burst detector can inspect it.
        let b3 = backlog.drain_batch(BATCH_EVENT_CAP, BATCH_TIME_CAP);
        assert_eq!(
            b3,
            vec![Event::Key(KeyEvent::new(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
            ))]
        );
        assert_eq!(backlog.len(), 1);

        assert_eq!(
            backlog.pop(),
            Some(Event::Key(KeyEvent::new(
                KeyCode::Char('b'),
                KeyModifiers::NONE,
            )))
        );
        assert!(backlog.is_empty());
    }

    #[test]
    fn next_loop_deadline_picks_earliest_across_all_sources_or_none_when_idle() {
        let now = Instant::now();
        assert_eq!(
            next_loop_deadline(
                false,
                Duration::from_millis(120),
                None,
                None,
                None,
                None,
                now
            ),
            None
        );

        let d_toast = now + Duration::from_millis(200);
        let d_leader = now + Duration::from_millis(150);
        let d_pacer = now + Duration::from_millis(10);
        let d_extra = now + Duration::from_millis(50);

        assert_eq!(
            next_loop_deadline(
                true,
                Duration::from_millis(120),
                Some(d_toast),
                Some(d_leader),
                Some(d_pacer),
                Some(d_extra),
                now
            ),
            Some(d_pacer)
        );
        assert_eq!(
            next_loop_deadline(
                true,
                Duration::from_millis(120),
                Some(d_toast),
                Some(d_leader),
                None,
                None,
                now
            ),
            Some(now + Duration::from_millis(120))
        );
    }

    fn mouse(kind: MouseEventKind, column: u16, modifiers: KeyModifiers) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row: 0,
            modifiers,
        })
    }

    fn drag(column: u16) -> Event {
        mouse(
            MouseEventKind::Drag(MouseButton::Left),
            column,
            KeyModifiers::NONE,
        )
    }

    fn up(column: u16) -> Event {
        mouse(
            MouseEventKind::Up(MouseButton::Left),
            column,
            KeyModifiers::NONE,
        )
    }

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// Feeds `events` through both interactive push entry points and asserts they agree.
    fn push_all_interactive(events: &[Event], drag_active: bool) -> Vec<Event> {
        let mut batch = Vec::new();
        let mut backlog = TermEventBacklog::new();
        for ev in events {
            coalesce_pushed_event_interactive(&mut batch, ev.clone(), drag_active);
            backlog.push_interactive(ev.clone(), drag_active);
        }
        assert_eq!(Vec::from(backlog.queue), batch);
        batch
    }

    #[test]
    fn interactive_collapses_moves_and_resizes_but_never_discrete_events() {
        for drag_active in [false, true] {
            assert_eq!(
                push_all_interactive(&[moved(1, 1), moved(2, 2), moved(3, 3)], drag_active),
                vec![moved(3, 3)]
            );
            assert_eq!(
                push_all_interactive(
                    &[Event::Resize(80, 24), Event::Resize(100, 30)],
                    drag_active
                ),
                vec![Event::Resize(100, 30)]
            );

            // Discrete events never collapse with each other and break move/resize coalescing.
            let discrete = [
                key(KeyCode::Char('j')),
                Event::Paste("x".into()),
                down(1, 0),
                up(1),
                mouse(MouseEventKind::ScrollUp, 1, KeyModifiers::NONE),
                mouse(MouseEventKind::ScrollDown, 1, KeyModifiers::NONE),
                Event::FocusGained,
                Event::FocusLost,
            ];
            for d in discrete {
                for edge in [moved(9, 9), Event::Resize(90, 30)] {
                    let events = [edge.clone(), d.clone(), d.clone(), edge];
                    assert_eq!(push_all_interactive(&events, drag_active), events.to_vec());
                }
            }
        }
    }

    #[test]
    fn interactive_drag_collapses_only_when_active_with_same_button_and_modifiers() {
        // Unconfirmed drags keep every sample so the threshold crossing survives.
        let threshold = [drag(0), drag(10), drag(0)];
        assert_eq!(push_all_interactive(&threshold, false), threshold.to_vec());

        assert_eq!(
            push_all_interactive(&[drag(0), drag(10), drag(20)], true),
            vec![drag(20)]
        );

        let right = mouse(
            MouseEventKind::Drag(MouseButton::Right),
            5,
            KeyModifiers::NONE,
        );
        let shifted = mouse(
            MouseEventKind::Drag(MouseButton::Left),
            5,
            KeyModifiers::SHIFT,
        );
        for other in [right, shifted] {
            let events = [drag(1), other];
            assert_eq!(push_all_interactive(&events, true), events.to_vec());
        }
    }

    #[test]
    fn interactive_drag_does_not_collapse_after_unprocessed_boundary() {
        let boundaries = [
            vec![up(10), down(20, 0)],
            vec![key(KeyCode::Esc)],
            vec![Event::FocusLost],
            vec![Event::Resize(90, 30)],
            vec![Event::Paste("x".into())],
        ];
        for boundary in boundaries {
            let mut events = vec![drag(10)];
            events.extend(boundary);
            events.extend([drag(21), drag(22)]);
            assert_eq!(push_all_interactive(&events, true), events);
        }

        // Events that cannot start a new drag keep an active drag collapsible.
        assert_eq!(
            push_all_interactive(&[drag(10), Event::FocusGained, drag(21), drag(22)], true),
            vec![drag(10), Event::FocusGained, drag(22)]
        );
    }

    #[test]
    fn drain_batch_interactive_stops_on_boundaries_and_leaves_rest_queued() {
        let scroll_up = mouse(MouseEventKind::ScrollUp, 6, KeyModifiers::NONE);
        let scroll_down = mouse(MouseEventKind::ScrollDown, 6, KeyModifiers::NONE);
        let paste_key = key(KeyCode::Char('a'));
        let paste = Event::Paste("p".into());
        let mut backlog = TermEventBacklog {
            queue: VecDeque::from(vec![
                drag(1),
                drag(2),
                down(3, 0),
                drag(4),
                drag(5),
                up(5),
                moved(6, 0),
                scroll_up.clone(),
                scroll_down.clone(),
                Event::Resize(80, 24),
                Event::Resize(90, 30),
                drag(7),
                key(KeyCode::Esc),
                drag(8),
                drag(9),
                moved(10, 0),
                paste_key.clone(),
                paste.clone(),
            ]),
        };

        let expected = [
            (vec![drag(2), down(3, 0)], 15),
            (vec![drag(5), up(5)], 12),
            (vec![moved(6, 0), scroll_up], 10),
            (vec![scroll_down], 9),
            (vec![Event::Resize(80, 24)], 8),
            (vec![Event::Resize(90, 30)], 7),
            // The unprocessed Esc keeps the later drags distinct; the paste key starts a new batch.
            (
                vec![drag(7), key(KeyCode::Esc), drag(8), drag(9), moved(10, 0)],
                2,
            ),
            (vec![paste_key], 1),
            (vec![paste], 0),
        ];
        for (want, left) in expected {
            assert_eq!(
                backlog.drain_batch_interactive(BATCH_EVENT_CAP, Duration::MAX, true),
                want
            );
            assert_eq!(backlog.len(), left);
        }

        // Unconfirmed drags are kept as-is and the batch still ends at Up.
        backlog.queue.extend([drag(1), drag(2), up(2), moved(3, 0)]);
        assert_eq!(
            backlog.drain_batch_interactive(BATCH_EVENT_CAP, Duration::MAX, false),
            vec![drag(1), drag(2), up(2)]
        );
        assert_eq!(backlog.len(), 1);
    }

    #[test]
    fn horizontal_scroll_invalidates_hitmap_but_up_stops_only_interactive_batches() {
        let [left, right] = [MouseEventKind::ScrollLeft, MouseEventKind::ScrollRight]
            .map(|kind| mouse(kind, 1, KeyModifiers::NONE));
        assert!(event_invalidates_hitmap(&left) && event_invalidates_hitmap(&right));
        assert!(!event_invalidates_hitmap(&up(1)));

        let mut backlog = TermEventBacklog {
            queue: VecDeque::from(vec![moved(1, 0), left.clone(), right.clone()]),
        };
        assert_eq!(
            backlog.drain_batch(BATCH_EVENT_CAP, Duration::MAX),
            vec![moved(1, 0), left]
        );
        assert_eq!(
            backlog.drain_batch(BATCH_EVENT_CAP, Duration::MAX),
            vec![right]
        );
    }

    #[test]
    fn plain_coalescing_and_drain_batch_keep_original_behavior() {
        let events = [
            drag(1),
            drag(2),
            Event::Resize(80, 24),
            Event::Resize(90, 30),
        ];
        let mut batch = Vec::new();
        let mut backlog = TermEventBacklog::new();
        for ev in events.clone() {
            coalesce_pushed_event(&mut batch, ev.clone());
            backlog.push(ev);
        }
        assert_eq!(batch, events.to_vec());
        assert_eq!(Vec::from(backlog.queue), events.to_vec());

        // `drain_batch` neither collapses drags nor stops after `Up`.
        let mut backlog = TermEventBacklog {
            queue: VecDeque::from(vec![drag(1), drag(2), up(2), moved(3, 0)]),
        };
        assert_eq!(
            backlog.drain_batch(BATCH_EVENT_CAP, Duration::MAX),
            vec![drag(1), drag(2), up(2), moved(3, 0)]
        );
        assert!(backlog.is_empty());
    }
}
