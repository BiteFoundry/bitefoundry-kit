//! Transient toast notification queue and leak-protected background task board.
//!
//! Provides zero-dependency, synchronous state containers for TUI status notifications:
//! - [`ToastQueue`]: deduplicating bounded queue with monotonic-clock expiry (`tick`,
//!   `next_expiry`) for zero-wakeup event-loop scheduling.
//! - [`TaskBoard`]: background task status tracker with [`STALE_TASK_AFTER`] (120s) leak
//!   protection so dropped/orphaned async requests never spin the UI indefinitely.

use std::time::{Duration, Instant};

/// Default lifetime for newly constructed [`Toast`] notifications (`4s`).
pub const DEFAULT_TOAST_TTL: Duration = Duration::from_secs(4);

/// Running tasks without an update for at least this duration are treated as leaked
/// and automatically pruned so orphaned background work cannot keep a spinner alive.
pub const STALE_TASK_AFTER: Duration = Duration::from_secs(120);

const DEFAULT_MAX_TOASTS: usize = 4;
const MAX_RETAINED_FINISHED_TASKS: usize = 3;

/// Visual severity tier for a transient [`Toast`] notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// Single transient status notification with a monotonic creation timestamp and TTL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub message: String,
    pub level: ToastLevel,
    pub created_at: Instant,
    pub ttl: Duration,
}

impl Toast {
    /// Creates a new [`Toast`] stamped with `Instant::now()` and [`DEFAULT_TOAST_TTL`].
    #[must_use]
    pub fn new(message: impl Into<String>, level: ToastLevel) -> Self {
        Self::with_ttl(message, level, DEFAULT_TOAST_TTL)
    }

    /// Creates a new [`Toast`] with an explicit lifetime `ttl`.
    #[must_use]
    pub fn with_ttl(message: impl Into<String>, level: ToastLevel, ttl: Duration) -> Self {
        Self {
            message: message.into(),
            level,
            created_at: Instant::now(),
            ttl,
        }
    }

    /// Creates an [`ToastLevel::Info`] toast.
    #[must_use]
    pub fn info(message: impl Into<String>) -> Self {
        Self::new(message, ToastLevel::Info)
    }

    /// Creates a [`ToastLevel::Success`] toast.
    #[must_use]
    pub fn success(message: impl Into<String>) -> Self {
        Self::new(message, ToastLevel::Success)
    }

    /// Creates a [`ToastLevel::Warning`] toast.
    #[must_use]
    pub fn warn(message: impl Into<String>) -> Self {
        Self::new(message, ToastLevel::Warning)
    }

    /// Creates an [`ToastLevel::Error`] toast.
    #[must_use]
    pub fn error(message: impl Into<String>) -> Self {
        Self::new(message, ToastLevel::Error)
    }

    /// Returns `true` once `ttl` has elapsed since `created_at` at monotonic time `now`.
    #[must_use]
    pub fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.created_at) >= self.ttl
    }

    /// Returns the deadline [`Instant`] when this toast expires.
    #[must_use]
    pub fn expiry(&self) -> Instant {
        self.created_at
            .checked_add(self.ttl)
            .unwrap_or(self.created_at)
    }
}

/// Bounded, deduplicating queue of active [`Toast`] notifications.
#[derive(Debug, Clone)]
pub struct ToastQueue {
    toasts: Vec<Toast>,
    max_entries: usize,
}

impl Default for ToastQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastQueue {
    /// Creates an empty [`ToastQueue`] holding up to 4 visible toasts.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            toasts: Vec::new(),
            max_entries: DEFAULT_MAX_TOASTS,
        }
    }

    /// Creates an empty [`ToastQueue`] bounded to at least 1 and at most `max_entries` toasts.
    #[must_use]
    pub fn with_max(max_entries: usize) -> Self {
        Self {
            toasts: Vec::new(),
            max_entries: max_entries.max(1),
        }
    }

    /// Pushes `toast`, deduplicating any existing entry with the same `(level, message)` by
    /// refreshing its timestamp and TTL in place.
    pub fn push(&mut self, toast: Toast) {
        let cap = self.max_entries.max(1);
        if let Some(existing) = self
            .toasts
            .iter_mut()
            .find(|t| t.level == toast.level && t.message == toast.message)
        {
            existing.created_at = toast.created_at;
            existing.ttl = toast.ttl;
            return;
        }
        self.toasts.push(toast);
        if self.toasts.len() > cap {
            let excess = self.toasts.len() - cap;
            self.toasts.drain(0..excess);
        }
    }

    /// Pushes an [`ToastLevel::Info`] toast.
    pub fn info(&mut self, message: impl Into<String>) {
        self.push(Toast::info(message));
    }

    /// Pushes a [`ToastLevel::Success`] toast.
    pub fn success(&mut self, message: impl Into<String>) {
        self.push(Toast::success(message));
    }

    /// Pushes a [`ToastLevel::Warning`] toast.
    pub fn warn(&mut self, message: impl Into<String>) {
        self.push(Toast::warn(message));
    }

    /// Pushes an [`ToastLevel::Error`] toast.
    pub fn error(&mut self, message: impl Into<String>) {
        self.push(Toast::error(message));
    }

    /// Evicts all toasts expired at `now`. Returns `true` if any toast was removed.
    pub fn tick(&mut self, now: Instant) -> bool {
        let before = self.toasts.len();
        self.toasts.retain(|toast| !toast.expired(now));
        self.toasts.len() != before
    }

    /// Returns the earliest expiry deadline across all queued toasts, or `None` if empty.
    #[must_use]
    pub fn next_expiry(&self) -> Option<Instant> {
        self.toasts.iter().map(Toast::expiry).min()
    }

    /// Returns all currently queued toasts in oldest-to-newest order.
    #[must_use]
    pub fn visible(&self) -> &[Toast] {
        &self.toasts
    }

    /// Returns the most recently pushed toast, if any.
    #[must_use]
    pub fn current(&self) -> Option<&Toast> {
        self.toasts.last()
    }

    /// Returns the number of currently queued toasts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.toasts.len()
    }

    /// Returns `true` when no toasts are queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.toasts.is_empty()
    }

    /// Removes all queued toasts immediately.
    pub fn clear(&mut self) {
        self.toasts.clear();
    }
}

/// Execution state of a tracked background task in [`TaskBoard`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskState {
    Running,
    Done,
    Failed(String),
}

/// Single background task tracked by [`TaskBoard`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskEntry {
    pub id: String,
    pub label: String,
    pub detail: Option<String>,
    pub state: TaskState,
    pub started_at: Instant,
    pub updated_at: Instant,
}

impl TaskEntry {
    /// Returns `true` while this task is actively running.
    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(self.state, TaskState::Running)
    }

    /// Returns `true` if this task is running and has exceeded [`STALE_TASK_AFTER`] at `now`.
    #[must_use]
    pub fn is_stale(&self, now: Instant) -> bool {
        self.is_running() && now.saturating_duration_since(self.updated_at) >= STALE_TASK_AFTER
    }

    /// Formats a concise one-line status string suitable for footer/header spinners.
    #[must_use]
    pub fn display(&self) -> String {
        match (&self.state, self.detail.as_deref()) {
            (TaskState::Running, Some(detail)) if !detail.is_empty() => {
                format!("{}: {detail}…", self.label)
            }
            (TaskState::Running, _) => format!("{}…", self.label),
            (TaskState::Done, _) => format!("{} done", self.label),
            (TaskState::Failed(err), _) => format!("{} failed: {err}", self.label),
        }
    }
}

/// Background task status tracker with automatic [`STALE_TASK_AFTER`] (120s) leak protection.
#[derive(Debug, Default, Clone)]
pub struct TaskBoard {
    tasks: Vec<TaskEntry>,
}

impl TaskBoard {
    /// Creates an empty [`TaskBoard`].
    #[must_use]
    pub const fn new() -> Self {
        Self { tasks: Vec::new() }
    }

    /// Starts (or restarts) a running task identified by `id` with human-readable `label`.
    pub fn start(&mut self, id: impl Into<String>, label: impl Into<String>) {
        self.start_at(id, label, Instant::now());
    }

    /// Starts (or restarts) a running task stamped at explicit monotonic time `now`.
    pub fn start_at(&mut self, id: impl Into<String>, label: impl Into<String>, now: Instant) {
        let id = id.into();
        let label = label.into();
        self.prune_stale(now);
        self.tasks.retain(|t| t.id != id);
        self.tasks.push(TaskEntry {
            id,
            label,
            detail: None,
            state: TaskState::Running,
            started_at: now,
            updated_at: now,
        });
    }

    /// Updates the progress `detail` of a running task `id` and refreshes its liveness clock.
    pub fn update(&mut self, id: &str, detail: impl Into<String>) -> bool {
        self.update_at(id, detail, Instant::now())
    }

    /// Updates a running task's progress `detail` at explicit monotonic time `now`.
    pub fn update_at(&mut self, id: &str, detail: impl Into<String>, now: Instant) -> bool {
        if let Some(entry) = self.tasks.iter_mut().find(|t| t.id == id && t.is_running()) {
            entry.detail = Some(detail.into());
            entry.updated_at = now;
            true
        } else {
            false
        }
    }

    /// Marks task `id` as [`TaskState::Done`], retaining up to 3 recent finished entries.
    pub fn finish(&mut self, id: &str) {
        self.complete_at(id, TaskState::Done, Instant::now());
    }

    /// Marks task `id` as [`TaskState::Failed`], retaining up to 3 recent finished entries.
    pub fn fail(&mut self, id: &str, error: impl Into<String>) {
        self.complete_at(id, TaskState::Failed(error.into()), Instant::now());
    }

    fn complete_at(&mut self, id: &str, state: TaskState, now: Instant) {
        self.prune_stale(now);
        let prev = self.tasks.iter().find(|t| t.id == id).cloned();
        self.tasks.retain(|t| t.id != id);
        let (label, started_at) = match prev {
            Some(entry) => (entry.label, entry.started_at),
            None => (id.to_string(), now),
        };
        self.tasks.push(TaskEntry {
            id: id.to_string(),
            label,
            detail: None,
            state,
            started_at,
            updated_at: now,
        });

        let mut finished_kept = 0usize;
        let mut keep = Vec::with_capacity(self.tasks.len());
        for entry in self.tasks.drain(..).rev() {
            if entry.is_running() {
                keep.push(entry);
            } else if finished_kept < MAX_RETAINED_FINISHED_TASKS {
                finished_kept += 1;
                keep.push(entry);
            }
        }
        keep.reverse();
        self.tasks = keep;
    }

    /// Removes all running tasks older than [`STALE_TASK_AFTER`] at `now`.
    /// Returns the number of leaked tasks pruned.
    pub fn prune_stale(&mut self, now: Instant) -> usize {
        let before = self.tasks.len();
        self.tasks.retain(|t| !t.is_stale(now));
        before - self.tasks.len()
    }

    /// Returns the first non-stale running task at `Instant::now()`.
    #[must_use]
    pub fn first_running(&self) -> Option<&TaskEntry> {
        self.first_running_at(Instant::now())
    }

    /// Returns the first non-stale running task at explicit monotonic time `now`.
    #[must_use]
    pub fn first_running_at(&self, now: Instant) -> Option<&TaskEntry> {
        self.tasks
            .iter()
            .find(|t| t.is_running() && !t.is_stale(now))
    }

    /// Returns `true` when at least one non-stale task is currently running.
    #[must_use]
    pub fn has_running(&self) -> bool {
        self.first_running().is_some()
    }

    /// Returns the count of non-stale currently running tasks.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.active_count_at(Instant::now())
    }

    /// Returns the count of non-stale running tasks at explicit monotonic time `now`.
    #[must_use]
    pub fn active_count_at(&self, now: Instant) -> usize {
        self.tasks
            .iter()
            .filter(|t| t.is_running() && !t.is_stale(now))
            .count()
    }

    /// Returns the most recently updated entry (running or finished), if any.
    #[must_use]
    pub fn last(&self) -> Option<&TaskEntry> {
        self.tasks.last()
    }

    /// Returns all entries currently stored on the board.
    #[must_use]
    pub fn entries(&self) -> &[TaskEntry] {
        &self.tasks
    }

    /// Clears all running and finished tasks.
    pub fn clear(&mut self) {
        self.tasks.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_queue_deduplicates_bounds_and_expires_monotonically() {
        let mut queue = ToastQueue::with_max(3);
        assert!(queue.is_empty());
        assert_eq!(queue.next_expiry(), None);

        let t0 = Instant::now();
        queue.push(Toast {
            message: "Sync failed".to_string(),
            level: ToastLevel::Error,
            created_at: t0,
            ttl: Duration::from_secs(4),
        });
        assert_eq!(queue.len(), 1);

        // Same level + message refreshes timestamp in place without duplicating.
        queue.push(Toast {
            message: "Sync failed".to_string(),
            level: ToastLevel::Error,
            created_at: t0 + Duration::from_secs(2),
            ttl: Duration::from_secs(4),
        });
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.next_expiry(), Some(t0 + Duration::from_secs(6)));

        // Different level with same text is kept distinct.
        queue.push(Toast {
            message: "Sync failed".to_string(),
            level: ToastLevel::Warning,
            created_at: t0,
            ttl: Duration::from_secs(2),
        });
        queue.push(Toast {
            message: "Saved".to_string(),
            level: ToastLevel::Success,
            created_at: t0,
            ttl: Duration::from_secs(5),
        });
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.visible().len(), 3);
        assert_eq!(queue.next_expiry(), Some(t0 + Duration::from_secs(2)));

        // Exceeding capacity evicts the oldest entry.
        queue.info("Newest info");
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.current().unwrap().level, ToastLevel::Info);

        // Tick at t0 + 2s evicts the warning toast (ttl = 2s).
        assert!(queue.tick(t0 + Duration::from_secs(2)));
        assert_eq!(queue.len(), 2);

        // Clearing empties queue completely.
        queue.clear();
        assert!(queue.is_empty());
        assert_eq!(queue.next_expiry(), None);
    }

    #[test]
    fn toast_convenience_constructors_and_methods_cover_all_levels() {
        let mut queue = ToastQueue::new();
        queue.info("i");
        queue.success("s");
        queue.warn("w");
        queue.error("e");
        assert_eq!(queue.len(), 4);
        assert_eq!(queue.visible()[0].level, ToastLevel::Info);
        assert_eq!(queue.visible()[1].level, ToastLevel::Success);
        assert_eq!(queue.visible()[2].level, ToastLevel::Warning);
        assert_eq!(queue.visible()[3].level, ToastLevel::Error);
    }

    #[test]
    fn task_board_lifecycle_update_and_120s_stale_expiry() {
        assert_eq!(STALE_TASK_AFTER, Duration::from_secs(120));
        let mut board = TaskBoard::new();
        assert!(!board.has_running());
        assert_eq!(board.active_count(), 0);

        let t0 = Instant::now();
        board.start_at("sync", "Syncing mail", t0);
        assert_eq!(
            board.first_running_at(t0).unwrap().display(),
            "Syncing mail…"
        );
        assert_eq!(board.active_count_at(t0), 1);

        // Progress update refreshes liveness timestamp and formats detail.
        assert!(board.update_at("sync", "42/100", t0 + Duration::from_secs(60)));
        assert_eq!(
            board
                .first_running_at(t0 + Duration::from_secs(120))
                .unwrap()
                .display(),
            "Syncing mail: 42/100…"
        );

        // 120s after the last update (t0 + 180s), the leaked task expires cleanly.
        let t_stale = t0 + Duration::from_secs(180);
        assert!(board.first_running_at(t_stale).is_none());
        assert_eq!(board.active_count_at(t_stale), 0);
        assert_eq!(board.prune_stale(t_stale), 1);
        assert!(board.entries().is_empty());

        // Start, finish, and fail preserve recent completed entries (up to 3).
        board.start("a", "Task A");
        assert!(board.has_running());
        assert_eq!(board.active_count(), 1);
        board.finish("a");
        assert!(!board.has_running());
        assert_eq!(board.last().unwrap().display(), "Task A done");

        board.start("b", "Task B");
        board.fail("b", "network timeout");
        assert_eq!(
            board.last().unwrap().display(),
            "Task B failed: network timeout"
        );

        board.start("c", "Task C");
        board.finish("c");
        board.start("d", "Task D");
        board.finish("d");
        // Only the 3 most recent finished tasks are retained.
        assert_eq!(board.entries().len(), 3);
        assert!(board.entries().iter().all(|e| e.id != "a"));

        board.clear();
        assert!(board.entries().is_empty());
    }
}
