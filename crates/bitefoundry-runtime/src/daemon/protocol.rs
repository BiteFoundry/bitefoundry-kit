//! Wire protocol frames, runtime metadata, status snapshots, and scope-matching policies
//! shared across BiteFoundry single-instance local IPC daemons.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::files::is_scope_compatible;

/// Policy governing how a caller's expected scope (e.g. `user_id`, `workspace_id`, `profile`,
/// or `vault_id`) is matched against a running daemon's advertised scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScopeMatchPolicy {
    /// Compatible if both scopes are equal when present, or if either side is unknown (`None` /
    /// empty). Matches [`is_scope_compatible`].
    #[default]
    Permissive,
    /// Compatible if both scopes are equal when present, or if the caller did not specify an
    /// expected scope (`None` / empty). Rejects attaching when the caller knows its scope
    /// (`Some`) but the running daemon advertises none (`None`).
    RequireDaemonScopeWhenExpected,
}

impl ScopeMatchPolicy {
    /// Evaluates whether `actual` satisfies `expected` under this policy.
    pub fn matches(self, expected: Option<&str>, actual: Option<&str>) -> bool {
        let exp = expected.map(str::trim).filter(|s| !s.is_empty());
        let act = actual.map(str::trim).filter(|s| !s.is_empty());
        match self {
            Self::Permissive => is_scope_compatible(exp, act),
            Self::RequireDaemonScopeWhenExpected => match (exp, act) {
                (Some(e), Some(a)) => e == a,
                (Some(_), None) => false,
                (None, _) => true,
            },
        }
    }
}

/// Runtime metadata persisted atomically (`0600` on Unix) to the daemon state file while a
/// [`super::DaemonHost`] is live.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonRuntimeInfo {
    /// OS process ID of the running daemon.
    pub pid: u32,
    /// Application/daemon semantic version string.
    pub version: String,
    /// Active IPC transport name (`"pipe"`, `"unix"`, or `"tcp"`).
    pub transport: String,
    /// Transport-specific endpoint address (named pipe path, socket path, or `127.0.0.1:<port>`).
    pub endpoint: String,
    /// 256-bit hex-encoded IPC authentication secret.
    pub secret: String,
    /// Optional scope identifier (e.g. `user_id`, `workspace_id`, `profile`, `vault_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Unix epoch timestamp (in seconds) when the daemon started.
    pub started_at_unix: u64,
    /// RFC 3339 UTC timestamp when the daemon started.
    pub started_at: String,
    /// Optional app-specific metadata persisted alongside runtime info.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub extra: serde_json::Value,
}

/// Live status snapshot reported by a running daemon in response to [`DaemonRequest::Status`]
/// and [`DaemonRequest::Subscribe`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatus {
    /// `true` when the daemon responded live over IPC.
    pub running: bool,
    /// OS process ID of the running daemon.
    pub pid: Option<u32>,
    /// Application/daemon semantic version string.
    pub version: Option<String>,
    /// Active IPC transport name (`"pipe"`, `"unix"`, or `"tcp"`).
    pub transport: Option<String>,
    /// Transport-specific endpoint address.
    pub endpoint: Option<String>,
    /// Optional scope identifier (e.g. `user_id`, `profile`, `vault_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// RFC 3339 UTC timestamp when the daemon started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// Elapsed uptime in whole seconds.
    pub uptime_secs: Option<u64>,
    /// Number of currently attached streaming TUI subscribers.
    pub attached_clients: usize,
    /// Whether the app's background sync engine is actively syncing.
    #[serde(default)]
    pub sync_busy: bool,
    /// Human-readable summary of the latest sync activity.
    #[serde(default)]
    pub sync_summary: String,
    /// RFC 3339 UTC timestamp of the most recent successful sync update, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<String>,
    /// Most recent sync error message, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Optional app-specific status fields (e.g. per-site statuses or note counts).
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub extra: serde_json::Value,
}

/// Mutable sync-engine status fields maintained inside [`super::DaemonHost`] and merged into
/// [`DaemonStatus`] snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncStatusSnapshot {
    pub sync_busy: bool,
    pub sync_summary: String,
    pub last_sync_at: Option<String>,
    pub last_error: Option<String>,
    pub extra: serde_json::Value,
}

fn none_default<T>() -> Option<T> {
    None
}

/// Initial authenticated frame sent by any client immediately after connecting to a daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(bound(deserialize = "Cmd: Deserialize<'de>, Focus: Deserialize<'de>"))]
pub struct AuthenticatedRequest<Cmd, Focus = ()> {
    /// Per-instance IPC authentication secret loaded from `DaemonRuntimeInfo::secret`.
    pub secret: String,
    /// Initial operation requested on this connection.
    #[serde(alias = "op")]
    pub request: DaemonRequest<Cmd, Focus>,
}

/// Client-to-daemon request frame used for both one-shot RPCs (wrapped in
/// [`AuthenticatedRequest`]) and subsequent messages on a subscribed streaming connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    bound(deserialize = "Cmd: Deserialize<'de>, Focus: Deserialize<'de>")
)]
pub enum DaemonRequest<Cmd, Focus = ()> {
    /// Lightweight liveness probe; daemon replies with [`DaemonResponse::Pong`].
    Ping,
    /// Queries current [`DaemonStatus`]; daemon replies with [`DaemonResponse::Status`].
    Status,
    /// Requests graceful daemon shutdown; daemon replies with [`DaemonResponse::Ack`].
    Shutdown,
    /// Upgrades the connection to a bidirectional streaming TUI session; daemon replies with
    /// [`DaemonResponse::Subscribed`] followed by [`DaemonResponse::Event`] frames.
    Subscribe,
    /// Forwards a single application command to the backend.
    Command { cmd: Cmd },
    /// Updates the active focus target in the backend.
    SetFocus { focus: Focus },
    /// Combined command and/or focus update (typically sent by one-shot CLI `nudge` calls).
    Nudge {
        #[serde(default = "none_default", skip_serializing_if = "Option::is_none")]
        cmd: Option<Cmd>,
        #[serde(default = "none_default", skip_serializing_if = "Option::is_none")]
        focus: Option<Focus>,
    },
    /// Keeps the daemon running until an explicit shutdown by disabling its idle exit; daemon
    /// replies with [`DaemonResponse::Ack`].
    DisableIdleShutdown,
}

/// Daemon-to-client response and streaming event frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum DaemonResponse<Ev> {
    /// Reply to [`DaemonRequest::Ping`].
    Pong,
    /// Reply to [`DaemonRequest::Status`].
    Status(DaemonStatus),
    /// Initial handshake reply to [`DaemonRequest::Subscribe`].
    Subscribed(DaemonStatus),
    /// Acknowledgement reply to [`DaemonRequest::Command`], [`DaemonRequest::SetFocus`],
    /// [`DaemonRequest::Nudge`], or [`DaemonRequest::Shutdown`].
    Ack {
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// Broadcast or replayed application event pushed to a subscribed client.
    Event(Ev),
    /// Protocol, framing, or authentication error reported by the daemon.
    Error { message: String },
}

/// Alias for [`DaemonResponse`] emphasizing bidirectional / streaming message usage.
pub type DaemonMessage<Ev> = DaemonResponse<Ev>;

/// Returns the current Unix timestamp in whole seconds (saturating at `0` before 1970).
pub fn current_unix_timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Formats a Unix timestamp in seconds as an RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`)
/// using pure integer civil-date arithmetic with zero external dependencies.
pub fn format_unix_rfc3339(unix_secs: u64) -> String {
    let days_since_epoch = (unix_secs / 86_400) as i64;
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil_from_days algorithm (proleptic Gregorian calendar).
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if month <= 2 { y + 1 } else { y };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Returns the current UTC time formatted as RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn now_rfc3339() -> String {
    format_unix_rfc3339(current_unix_timestamp())
}
