//! Adaptive background synchronization primitives: atomic idle/focus/auth-pause tracking,
//! exponential jittered error backoff, periodic idle throttling, and generic per-endpoint
//! circuit breakers.

use std::{
    collections::HashMap,
    hash::Hash,
    sync::atomic::{AtomicU64, AtomicU8, Ordering},
    time::{Duration, Instant},
};

use rand::Rng;

/// Default idle duration (in seconds) before polling slows down by `4x`.
pub const DEFAULT_IDLE_THRESHOLD_SECS: u64 = 120;
/// Default deep-idle duration (in seconds) before polling slows down by `10x`.
pub const DEFAULT_DEEP_IDLE_THRESHOLD_SECS: u64 = 600;
/// Default ceiling (in milliseconds) for exponential transient error backoff (5 minutes).
pub const DEFAULT_MAX_ERROR_BACKOFF_MS: u64 = 300_000;
/// Default minimum `Retry-After` clamp (in seconds).
pub const DEFAULT_MIN_RETRY_AFTER_SECS: u64 = 5;
/// Default maximum `Retry-After` clamp (in seconds).
pub const DEFAULT_MAX_RETRY_AFTER_SECS: u64 = 300;

/// Terminal/window focus state observed by a TUI or desktop host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum WindowFocusState {
    #[default]
    Unknown = 0,
    Focused = 1,
    Unfocused = 2,
}

impl WindowFocusState {
    fn from_u8(val: u8) -> Self {
        match val {
            1 => Self::Focused,
            2 => Self::Unfocused,
            _ => Self::Unknown,
        }
    }
}

/// Lock-free shared synchronization state shared between UI/event loops and background sync lanes.
///
/// Tracks monotonic user activity timestamps relative to a fixed epoch, a monotonically increasing
/// `activity_seq` counter, an auth-expiry pause deadline, and terminal window focus state.
#[derive(Debug)]
pub struct SyncSharedState {
    epoch: Instant,
    last_activity_ms: AtomicU64,
    activity_seq: AtomicU64,
    auth_pause_until_ms: AtomicU64,
    window_focus: AtomicU8,
}

impl Default for SyncSharedState {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncSharedState {
    /// Creates a new [`SyncSharedState`] anchored at `Instant::now()`.
    pub fn new() -> Self {
        Self::with_epoch(Instant::now())
    }

    /// Creates a new [`SyncSharedState`] anchored at an explicit `epoch` (useful for deterministic
    /// tests).
    pub fn with_epoch(epoch: Instant) -> Self {
        Self {
            epoch,
            last_activity_ms: AtomicU64::new(0),
            activity_seq: AtomicU64::new(0),
            auth_pause_until_ms: AtomicU64::new(0),
            window_focus: AtomicU8::new(WindowFocusState::Unknown as u8),
        }
    }

    /// Records interactive user activity at `now` and bumps `activity_seq`.
    pub fn record_activity(&self, now: Instant) {
        let ms = now.saturating_duration_since(self.epoch).as_millis() as u64;
        self.last_activity_ms.store(ms, Ordering::Release);
        self.activity_seq.fetch_add(1, Ordering::AcqRel);
    }

    /// Returns `(idle_duration, activity_seq)` as observed at `now`.
    pub fn idle_snapshot(&self, now: Instant) -> (Duration, u64) {
        let seq = self.activity_seq.load(Ordering::Acquire);
        let last_ms = self.last_activity_ms.load(Ordering::Acquire);
        let now_ms = now.saturating_duration_since(self.epoch).as_millis() as u64;
        (Duration::from_millis(now_ms.saturating_sub(last_ms)), seq)
    }

    /// Returns the current monotonic `activity_seq` counter.
    pub fn activity_seq(&self) -> u64 {
        self.activity_seq.load(Ordering::Acquire)
    }

    /// Returns the current [`WindowFocusState`].
    pub fn window_focus(&self) -> WindowFocusState {
        WindowFocusState::from_u8(self.window_focus.load(Ordering::Acquire))
    }

    /// Updates the [`WindowFocusState`] and returns the previous state.
    pub fn set_window_focus(&self, state: WindowFocusState) -> WindowFocusState {
        let prev = self.window_focus.swap(state as u8, Ordering::AcqRel);
        WindowFocusState::from_u8(prev)
    }

    /// Pauses background polling across sync lanes for `duration` starting at `now` (e.g. after a
    /// `401 Unauthorized` response while waiting for token refresh/re-authentication).
    pub fn pause_auth(&self, now: Instant, duration: Duration) {
        let until_ms = (now.saturating_duration_since(self.epoch) + duration).as_millis() as u64;
        self.auth_pause_until_ms
            .store(until_ms.max(1), Ordering::Release);
    }

    /// Clears any active auth-expiry pause immediately.
    pub fn clear_auth_pause(&self) {
        self.auth_pause_until_ms.store(0, Ordering::Release);
    }

    /// Returns `true` while an auth-expiry pause is active at `now`.
    pub fn is_auth_paused(&self, now: Instant) -> bool {
        let until_ms = self.auth_pause_until_ms.load(Ordering::Acquire);
        if until_ms == 0 {
            return false;
        }
        let now_ms = now.saturating_duration_since(self.epoch).as_millis() as u64;
        now_ms < until_ms
    }
}

/// Exponential `2^n` capped transient-error backoff tracker with `[0.8, 1.2]` jitter and
/// degraded-state transition reporting.
#[derive(Debug, Clone)]
pub struct ErrorBackoffState {
    base_ms: u64,
    max_ms: u64,
    consecutive_failures: u32,
    next_retry_at: Option<Instant>,
    degraded: bool,
}

impl ErrorBackoffState {
    /// Creates a new [`ErrorBackoffState`] with `base_ms` initial delay and
    /// [`DEFAULT_MAX_ERROR_BACKOFF_MS`] cap.
    pub fn new(base_ms: u64) -> Self {
        Self::with_max_backoff(base_ms, DEFAULT_MAX_ERROR_BACKOFF_MS)
    }

    /// Creates a new [`ErrorBackoffState`] with explicit `base_ms` and `max_ms` ceiling.
    pub fn with_max_backoff(base_ms: u64, max_ms: u64) -> Self {
        Self {
            base_ms: base_ms.max(1),
            max_ms: max_ms.max(1),
            consecutive_failures: 0,
            next_retry_at: None,
            degraded: false,
        }
    }

    /// Computes capped exponential backoff `base_ms * 2^(failures.min(6))` scaled by
    /// `jitter_factor` using [`DEFAULT_MAX_ERROR_BACKOFF_MS`].
    pub fn compute_backoff_ms(base_ms: u64, failures: u32, jitter_factor: f64) -> u64 {
        Self::compute_backoff_ms_capped(
            base_ms,
            DEFAULT_MAX_ERROR_BACKOFF_MS,
            failures,
            jitter_factor,
        )
    }

    /// Computes capped exponential backoff `base_ms * 2^(failures.min(6))` scaled by
    /// `jitter_factor` and clamped to `[1, max_ms]`.
    pub fn compute_backoff_ms_capped(
        base_ms: u64,
        max_ms: u64,
        failures: u32,
        jitter_factor: f64,
    ) -> u64 {
        let cap = max_ms.max(1);
        let shift = failures.min(6);
        let raw_ms = base_ms.max(1).saturating_mul(1u64 << shift).min(cap);
        let jittered = (raw_ms as f64 * jitter_factor).round() as u64;
        jittered.clamp(1, cap)
    }

    /// Records a transient failure at `now` using random `[0.8, 1.2]` jitter.
    ///
    /// Returns `true` iff this failure transitioned the tracker into the degraded state.
    pub fn record_transient_failure(&mut self, now: Instant) -> bool {
        let jitter = rand::thread_rng().gen_range(0.8_f64..=1.2_f64);
        self.record_transient_failure_with_jitter(now, jitter)
    }

    /// Deterministic variant of [`Self::record_transient_failure`] using an explicit
    /// `jitter_factor`.
    pub fn record_transient_failure_with_jitter(
        &mut self,
        now: Instant,
        jitter_factor: f64,
    ) -> bool {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let delay_ms = Self::compute_backoff_ms_capped(
            self.base_ms,
            self.max_ms,
            self.consecutive_failures,
            jitter_factor,
        );
        self.next_retry_at = Some(now + Duration::from_millis(delay_ms));
        if !self.degraded {
            self.degraded = true;
            true
        } else {
            false
        }
    }

    /// Resets failure count and retry window. Returns `true` iff this transitioned out of the
    /// degraded state.
    pub fn record_success(&mut self) -> bool {
        self.consecutive_failures = 0;
        self.next_retry_at = None;
        if self.degraded {
            self.degraded = false;
            true
        } else {
            false
        }
    }

    /// Clears the active backoff window and failure count without altering `degraded`.
    pub fn reset_window(&mut self) {
        self.consecutive_failures = 0;
        self.next_retry_at = None;
    }

    /// Returns `true` while retries should wait at `now`.
    pub fn is_backed_off(&self, now: Instant) -> bool {
        self.next_retry_at.is_some_and(|until| now < until)
    }

    /// Returns the instant after which the next retry is permitted, if backed off.
    pub fn next_retry_at(&self) -> Option<Instant> {
        self.next_retry_at
    }

    /// Returns the number of consecutive failures since the last success or window reset.
    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }

    /// Returns `true` while the sync lane is in the degraded state.
    pub fn is_degraded(&self) -> bool {
        self.degraded
    }
}

/// Maps idle duration to a polling cadence multiplier (`1x`, `4x`, or `10x`) using the default
/// idle thresholds ([`DEFAULT_IDLE_THRESHOLD_SECS`], [`DEFAULT_DEEP_IDLE_THRESHOLD_SECS`]).
pub fn idle_multiplier(idle_duration: Duration) -> u64 {
    idle_multiplier_with_thresholds(
        idle_duration,
        DEFAULT_IDLE_THRESHOLD_SECS,
        DEFAULT_DEEP_IDLE_THRESHOLD_SECS,
    )
}

/// Maps idle duration to a polling cadence multiplier (`1x`, `4x`, or `10x`) using custom
/// thresholds in seconds.
pub fn idle_multiplier_with_thresholds(
    idle_duration: Duration,
    idle_threshold_secs: u64,
    deep_idle_threshold_secs: u64,
) -> u64 {
    let secs = idle_duration.as_secs();
    if secs >= deep_idle_threshold_secs {
        10
    } else if secs >= idle_threshold_secs {
        4
    } else {
        1
    }
}

/// Computes the effective idle multiplier for an active-focus lane given [`WindowFocusState`]:
/// keeps `1x` while focused/unknown, and applies at least `4x` (up to `10x` in deep idle) while
/// unfocused.
pub fn effective_active_idle_multiplier(
    window_focus: WindowFocusState,
    idle_duration: Duration,
) -> u64 {
    match window_focus {
        WindowFocusState::Focused | WindowFocusState::Unknown => 1,
        WindowFocusState::Unfocused => idle_multiplier(idle_duration).max(4),
    }
}

/// Throttles periodic timer ticks according to an idle multiplier, resetting immediately whenever
/// `activity_seq` advances.
#[derive(Debug, Default, Clone)]
pub struct PeriodicBackoffTracker {
    tick_count: u64,
    last_activity_seq: u64,
}

impl PeriodicBackoffTracker {
    /// Creates a fresh [`PeriodicBackoffTracker`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Advances one periodic tick using [`idle_multiplier`], returning `true` when the tick should
    /// execute work.
    pub fn on_tick(&mut self, idle_duration: Duration, activity_seq: u64) -> bool {
        self.on_tick_with_multiplier(idle_multiplier(idle_duration), activity_seq)
    }

    /// Advances one periodic tick with an explicit multiplier `mult`, returning `true` when the
    /// tick should execute work.
    pub fn on_tick_with_multiplier(&mut self, mult: u64, activity_seq: u64) -> bool {
        if activity_seq != self.last_activity_seq {
            self.last_activity_seq = activity_seq;
            self.tick_count = 0;
        }
        if mult <= 1 {
            self.tick_count = 0;
            return true;
        }
        self.tick_count = self.tick_count.saturating_add(1);
        self.tick_count.is_multiple_of(mult)
    }

    /// Resets accumulated tick count.
    pub fn reset(&mut self) {
        self.tick_count = 0;
    }
}

/// Parses an optional `Retry-After` delay (in seconds) from an HTTP error or header text such as
/// `"Retry-After: 45"`, `"retry-after=30"`, or `"retry after 12 seconds"`.
pub fn parse_retry_after_secs(text: &str) -> Option<u64> {
    let lower = text.to_ascii_lowercase();
    for needle in ["retry-after:", "retry-after=", "retry after "] {
        if let Some(idx) = lower.find(needle) {
            let rest = lower[idx + needle.len()..].trim_start();
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(secs) = digits.parse::<u64>() {
                return Some(secs);
            }
        }
    }
    None
}

/// Observable state of a single endpoint in [`EndpointCircuitBreaker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open { cooldown_until: Instant },
    HalfOpen,
}

/// Policy configuration for [`EndpointCircuitBreaker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitBreakerConfig {
    /// Consecutive failures required before opening the circuit (minimum `1`, default `1`).
    pub failure_threshold: u32,
    /// Base cooldown duration applied once the failure threshold is reached (default `15s`).
    pub base_cooldown: Duration,
    /// Maximum cooldown duration under exponential growth (default `300s`).
    pub max_cooldown: Duration,
}

impl Default for CircuitBreakerConfig {
    fn default() -> Self {
        Self {
            failure_threshold: 1,
            base_cooldown: Duration::from_secs(15),
            max_cooldown: Duration::from_secs(300),
        }
    }
}

impl CircuitBreakerConfig {
    /// Creates a [`CircuitBreakerConfig`] clamping `failure_threshold` to at least `1` and
    /// ensuring `max_cooldown >= base_cooldown`.
    pub fn new(failure_threshold: u32, base_cooldown: Duration, max_cooldown: Duration) -> Self {
        let base = base_cooldown.max(Duration::from_millis(1));
        let max = max_cooldown.max(base);
        Self {
            failure_threshold: failure_threshold.max(1),
            base_cooldown: base,
            max_cooldown: max,
        }
    }
}

/// Outcome returned when recording a failure in [`EndpointCircuitBreaker`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitTripOutcome {
    /// `true` if the endpoint circuit is now open (either threshold reached or explicit cooldown).
    pub is_open: bool,
    /// `true` iff this failure transitioned the endpoint from `Closed`/`HalfOpen` into `Open`.
    pub newly_opened: bool,
    /// Updated consecutive failure count for the endpoint.
    pub consecutive_failures: u32,
    /// Applied cooldown duration when the circuit opened.
    pub cooldown: Option<Duration>,
}

#[derive(Debug, Clone, Default)]
struct EndpointEntry {
    consecutive_failures: u32,
    cooldown_until: Option<Instant>,
    half_open_probe_active: bool,
}

impl EndpointEntry {
    fn state_at(&self, now: Instant) -> CircuitState {
        match self.cooldown_until {
            Some(until) if now < until => CircuitState::Open {
                cooldown_until: until,
            },
            Some(_) => CircuitState::HalfOpen,
            None => CircuitState::Closed,
        }
    }
}

/// Generic per-endpoint circuit breaker supporting `Closed` -> `Open` -> `HalfOpen` -> `Closed`
/// transitions, configurable failure thresholds, exponential jittered cooldowns, and explicit
/// `Retry-After` cooldown overrides.
#[derive(Debug, Clone)]
pub struct EndpointCircuitBreaker<K: Eq + Hash + Clone> {
    config: CircuitBreakerConfig,
    entries: HashMap<K, EndpointEntry>,
}

impl<K: Eq + Hash + Clone> Default for EndpointCircuitBreaker<K> {
    fn default() -> Self {
        Self::new(CircuitBreakerConfig::default())
    }
}

impl<K: Eq + Hash + Clone> EndpointCircuitBreaker<K> {
    /// Creates a new [`EndpointCircuitBreaker`] with `config`.
    pub fn new(config: CircuitBreakerConfig) -> Self {
        let sanitized = CircuitBreakerConfig::new(
            config.failure_threshold,
            config.base_cooldown,
            config.max_cooldown,
        );
        Self {
            config: sanitized,
            entries: HashMap::new(),
        }
    }

    /// Convenience constructor for a fixed-cooldown threshold breaker.
    pub fn with_threshold_and_cooldown(failure_threshold: u32, cooldown: Duration) -> Self {
        Self::new(CircuitBreakerConfig::new(
            failure_threshold,
            cooldown,
            cooldown,
        ))
    }

    /// Returns the active [`CircuitBreakerConfig`].
    pub fn config(&self) -> CircuitBreakerConfig {
        self.config
    }

    /// Evaluates the current [`CircuitState`] for `key` at `now` without mutating state.
    pub fn state_at(&self, key: &K, now: Instant) -> CircuitState {
        self.entries
            .get(key)
            .map_or(CircuitState::Closed, |entry| entry.state_at(now))
    }

    /// Returns the remaining cooldown duration for `key` if it is currently `Open` at `now`.
    pub fn remaining_cooldown(&self, key: &K, now: Instant) -> Option<Duration> {
        match self.state_at(key, now) {
            CircuitState::Open { cooldown_until } => {
                Some(cooldown_until.saturating_duration_since(now))
            }
            CircuitState::Closed | CircuitState::HalfOpen => None,
        }
    }

    /// Returns the consecutive failure count tracked for `key`.
    pub fn consecutive_failures(&self, key: &K) -> u32 {
        self.entries.get(key).map_or(0, |e| e.consecutive_failures)
    }

    /// Checks whether a request to `key` is permitted at `now`.
    ///
    /// - `Closed`: returns `true`.
    /// - `Open`: returns `false`.
    /// - `HalfOpen`: admits a single probe request (returning `true` once) and rejects concurrent
    ///   calls until the probe settles via [`Self::record_success`] or [`Self::record_failure`].
    pub fn should_allow(&mut self, key: &K, now: Instant) -> bool {
        let Some(entry) = self.entries.get_mut(key) else {
            return true;
        };
        match entry.state_at(now) {
            CircuitState::Closed => true,
            CircuitState::Open { .. } => false,
            CircuitState::HalfOpen => {
                if entry.half_open_probe_active {
                    false
                } else {
                    entry.half_open_probe_active = true;
                    true
                }
            }
        }
    }

    /// Records a successful call to `key`, transitioning it back to `Closed` and clearing failure
    /// counters. Returns `true` if the endpoint had previously been open, half-open, or failing.
    pub fn record_success(&mut self, key: &K) -> bool {
        let Some(entry) = self.entries.get_mut(key) else {
            return false;
        };
        let was_tripped = entry.cooldown_until.is_some() || entry.consecutive_failures > 0;
        entry.consecutive_failures = 0;
        entry.cooldown_until = None;
        entry.half_open_probe_active = false;
        was_tripped
    }

    /// Records a failure for `key` at `now` using default `[0.85, 1.15]` jitter.
    pub fn record_failure(&mut self, key: K, now: Instant) -> CircuitTripOutcome {
        self.record_failure_with_cooldown(key, now, None)
    }

    /// Records a failure for `key` at `now`, optionally enforcing an explicit `cooldown_override`
    /// (for example, derived from [`parse_retry_after_secs`]).
    pub fn record_failure_with_cooldown(
        &mut self,
        key: K,
        now: Instant,
        cooldown_override: Option<Duration>,
    ) -> CircuitTripOutcome {
        let jitter = rand::thread_rng().gen_range(0.85_f64..=1.15_f64);
        self.record_failure_with_jitter(key, now, jitter, cooldown_override)
    }

    /// Deterministic failure recorder using an explicit `jitter_factor` and optional
    /// `cooldown_override`.
    pub fn record_failure_with_jitter(
        &mut self,
        key: K,
        now: Instant,
        jitter_factor: f64,
        cooldown_override: Option<Duration>,
    ) -> CircuitTripOutcome {
        let entry = self.entries.entry(key).or_default();
        let was_open = matches!(entry.state_at(now), CircuitState::Open { .. });
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        entry.half_open_probe_active = false;

        let should_open = cooldown_override.is_some()
            || entry.consecutive_failures >= self.config.failure_threshold;

        if !should_open {
            return CircuitTripOutcome {
                is_open: false,
                newly_opened: false,
                consecutive_failures: entry.consecutive_failures,
                cooldown: None,
            };
        }

        let cooldown = if let Some(explicit) = cooldown_override {
            explicit.max(Duration::from_millis(1))
        } else {
            let over_threshold = entry
                .consecutive_failures
                .saturating_sub(self.config.failure_threshold);
            let base_ms = self.config.base_cooldown.as_millis().min(u64::MAX as u128) as u64;
            let max_ms = self.config.max_cooldown.as_millis().min(u64::MAX as u128) as u64;
            let ms = ErrorBackoffState::compute_backoff_ms_capped(
                base_ms,
                max_ms,
                over_threshold,
                jitter_factor,
            );
            Duration::from_millis(ms)
        };

        entry.cooldown_until = Some(now + cooldown);

        CircuitTripOutcome {
            is_open: true,
            newly_opened: !was_open,
            consecutive_failures: entry.consecutive_failures,
            cooldown: Some(cooldown),
        }
    }

    /// Resets a single endpoint back to `Closed`.
    pub fn reset(&mut self, key: &K) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.consecutive_failures = 0;
            entry.cooldown_until = None;
            entry.half_open_probe_active = false;
        }
    }

    /// Resets every tracked endpoint back to `Closed`.
    pub fn reset_all(&mut self) {
        for entry in self.entries.values_mut() {
            entry.consecutive_failures = 0;
            entry.cooldown_until = None;
            entry.half_open_probe_active = false;
        }
    }

    /// Counts how many endpoints are currently `Open` at `now`.
    pub fn open_count(&self, now: Instant) -> usize {
        self.entries
            .values()
            .filter(|entry| matches!(entry.state_at(now), CircuitState::Open { .. }))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_state_tracks_idle_focus_and_auth_pause() {
        let t0 = Instant::now();
        let state = SyncSharedState::with_epoch(t0);

        assert_eq!(state.window_focus(), WindowFocusState::Unknown);
        assert_eq!(
            state.set_window_focus(WindowFocusState::Focused),
            WindowFocusState::Unknown
        );
        assert_eq!(state.window_focus(), WindowFocusState::Focused);
        assert_eq!(
            state.set_window_focus(WindowFocusState::Unfocused),
            WindowFocusState::Focused
        );

        let (idle0, seq0) = state.idle_snapshot(t0 + Duration::from_secs(10));
        assert_eq!(idle0, Duration::from_secs(10));
        assert_eq!(seq0, 0);

        state.record_activity(t0 + Duration::from_secs(10));
        let (idle1, seq1) = state.idle_snapshot(t0 + Duration::from_secs(15));
        assert_eq!(idle1, Duration::from_secs(5));
        assert_eq!(seq1, 1);

        assert!(!state.is_auth_paused(t0 + Duration::from_secs(15)));
        state.pause_auth(t0 + Duration::from_secs(15), Duration::from_secs(30));
        assert!(state.is_auth_paused(t0 + Duration::from_secs(44)));
        assert!(!state.is_auth_paused(t0 + Duration::from_secs(45)));

        state.pause_auth(t0 + Duration::from_secs(50), Duration::from_secs(60));
        state.clear_auth_pause();
        assert!(!state.is_auth_paused(t0 + Duration::from_secs(55)));
    }

    #[test]
    fn error_backoff_progression_cap_and_jitter_bounds() {
        // Exponential 2^n progression capped at DEFAULT_MAX_ERROR_BACKOFF_MS.
        assert_eq!(ErrorBackoffState::compute_backoff_ms(1_000, 0, 1.0), 1_000);
        assert_eq!(ErrorBackoffState::compute_backoff_ms(1_000, 1, 1.0), 2_000);
        assert_eq!(ErrorBackoffState::compute_backoff_ms(1_000, 2, 1.0), 4_000);
        assert_eq!(ErrorBackoffState::compute_backoff_ms(1_000, 3, 1.0), 8_000);
        assert_eq!(ErrorBackoffState::compute_backoff_ms(1_000, 6, 1.0), 64_000);
        assert_eq!(
            ErrorBackoffState::compute_backoff_ms(1_000, 99, 1.0),
            64_000
        );
        assert_eq!(
            ErrorBackoffState::compute_backoff_ms(100_000, 5, 1.2),
            DEFAULT_MAX_ERROR_BACKOFF_MS
        );

        let t0 = Instant::now();
        let mut backoff = ErrorBackoffState::new(10_000);
        assert!(!backoff.is_degraded());
        assert!(!backoff.is_backed_off(t0));

        // First failure transitions into degraded and applies [0.8, 1.2] jitter around 20_000ms.
        assert!(backoff.record_transient_failure(t0));
        assert!(backoff.is_degraded());
        assert_eq!(backoff.consecutive_failures(), 1);
        let until = backoff.next_retry_at().unwrap();
        let delay = until.saturating_duration_since(t0);
        assert!(
            delay >= Duration::from_millis(16_000) && delay <= Duration::from_millis(24_000),
            "expected [16s, 24s], got {delay:?}"
        );
        assert!(backoff.is_backed_off(t0 + Duration::from_millis(15_999)));
        assert!(!backoff.is_backed_off(t0 + Duration::from_millis(24_001)));

        // Second failure does not re-emit degraded transition.
        assert!(!backoff.record_transient_failure(t0));
        assert_eq!(backoff.consecutive_failures(), 2);

        // Success recovers out of degraded state.
        assert!(backoff.record_success());
        assert!(!backoff.is_degraded());
        assert!(!backoff.record_success());
    }

    #[test]
    fn idle_multiplier_and_periodic_tracker_throttle_and_reset_on_activity() {
        assert_eq!(idle_multiplier(Duration::from_secs(0)), 1);
        assert_eq!(idle_multiplier(Duration::from_secs(119)), 1);
        assert_eq!(idle_multiplier(Duration::from_secs(120)), 4);
        assert_eq!(idle_multiplier(Duration::from_secs(599)), 4);
        assert_eq!(idle_multiplier(Duration::from_secs(600)), 10);

        assert_eq!(
            effective_active_idle_multiplier(WindowFocusState::Focused, Duration::from_secs(900)),
            1
        );
        assert_eq!(
            effective_active_idle_multiplier(WindowFocusState::Unfocused, Duration::from_secs(5)),
            4
        );
        assert_eq!(
            effective_active_idle_multiplier(WindowFocusState::Unfocused, Duration::from_secs(700)),
            10
        );

        let mut tracker = PeriodicBackoffTracker::new();
        assert!(tracker.on_tick(Duration::from_secs(10), 1));
        // Idle (4x): fires on every 4th tick.
        assert!(!tracker.on_tick(Duration::from_secs(200), 1));
        assert!(!tracker.on_tick(Duration::from_secs(200), 1));
        assert!(!tracker.on_tick(Duration::from_secs(200), 1));
        assert!(tracker.on_tick(Duration::from_secs(200), 1));

        // New user activity resets tick counter immediately.
        assert!(!tracker.on_tick(Duration::from_secs(200), 1));
        assert!(!tracker.on_tick(Duration::from_secs(200), 2));
        assert!(tracker.on_tick(Duration::from_secs(5), 2));
    }

    #[test]
    fn circuit_breaker_transitions_closed_open_half_open_closed() {
        let t0 = Instant::now();
        let cfg = CircuitBreakerConfig::new(2, Duration::from_secs(10), Duration::from_secs(60));
        let mut cb = EndpointCircuitBreaker::new(cfg);

        assert_eq!(cb.state_at(&"chats", t0), CircuitState::Closed);
        assert!(cb.should_allow(&"chats", t0));

        // Failure #1 is below threshold (2): remains Closed.
        let r1 = cb.record_failure_with_jitter("chats", t0, 1.0, None);
        assert!(!r1.is_open);
        assert!(!r1.newly_opened);
        assert_eq!(r1.consecutive_failures, 1);
        assert_eq!(cb.state_at(&"chats", t0), CircuitState::Closed);

        // Failure #2 reaches threshold: opens for 10s.
        let r2 = cb.record_failure_with_jitter("chats", t0, 1.0, None);
        assert!(r2.is_open);
        assert!(r2.newly_opened);
        assert_eq!(r2.cooldown, Some(Duration::from_secs(10)));
        assert_eq!(cb.open_count(t0), 1);
        assert!(!cb.should_allow(&"chats", t0 + Duration::from_secs(5)));
        assert_eq!(
            cb.remaining_cooldown(&"chats", t0 + Duration::from_secs(4)),
            Some(Duration::from_secs(6))
        );
        // Unrelated endpoint stays Closed.
        assert!(cb.should_allow(&"channels", t0 + Duration::from_secs(5)));

        // After cooldown expires -> HalfOpen: allows exactly one probe.
        let t_half = t0 + Duration::from_secs(10);
        assert_eq!(cb.state_at(&"chats", t_half), CircuitState::HalfOpen);
        assert!(cb.should_allow(&"chats", t_half));
        assert!(!cb.should_allow(&"chats", t_half));

        // Probe failure re-opens with doubled cooldown (20s).
        let r3 = cb.record_failure_with_jitter("chats", t_half, 1.0, None);
        assert!(r3.is_open);
        assert!(r3.newly_opened);
        assert_eq!(r3.cooldown, Some(Duration::from_secs(20)));
        assert!(!cb.should_allow(&"chats", t_half + Duration::from_secs(19)));

        // Next half-open probe succeeds -> Closed.
        let t_recover = t_half + Duration::from_secs(20);
        assert!(cb.should_allow(&"chats", t_recover));
        assert!(cb.record_success(&"chats"));
        assert_eq!(cb.state_at(&"chats", t_recover), CircuitState::Closed);
        assert_eq!(cb.consecutive_failures(&"chats"), 0);
        assert_eq!(cb.open_count(t_recover), 0);
    }

    #[test]
    fn parse_retry_after_secs_extracts_header_variants() {
        assert_eq!(
            parse_retry_after_secs("HTTP 429; Retry-After: 45"),
            Some(45)
        );
        assert_eq!(
            parse_retry_after_secs("rate limited (retry-after=120)"),
            Some(120)
        );
        assert_eq!(
            parse_retry_after_secs("Please retry after 12 seconds"),
            Some(12)
        );
        assert_eq!(parse_retry_after_secs("Retry-After:   0"), Some(0));
        assert_eq!(
            parse_retry_after_secs("Retry-After: Wed, 21 Oct 2026"),
            None
        );
        assert_eq!(parse_retry_after_secs("connection timed out"), None);
    }
}
