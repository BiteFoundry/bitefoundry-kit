//! App-agnostic single-instance local IPC daemon host, client, protocol, and lifecycle primitives
//! shared across BiteFoundry apps.
//!
//! Keeps domain-specific sync engines, events, and storage inside each application while sharing:
//! - [`files`]: [`DaemonPaths`], atomic stale-aware [`StartupLockGuard`], `0600` secret state file
//!   writes, stale/owned cleanup, and scope compatibility checks.
//! - [`ipc`]: Cross-platform [`IpcListener`] / [`IpcStream`] (Windows Named Pipes, Unix Domain
//!   Sockets with 90-byte `sun_path` XDG/tmp fallback, loopback TCP fallback) and fast liveness
//!   probing.
//! - [`framing`]: Bounded 4 MiB JSON-line framing and single-roundtrip JSON RPC helpers.
//! - [`process`]: Detached background spawning (`CREATE_NO_WINDOW | DETACHED_PROCESS` on Windows),
//!   shutdown file-removal waits, and RAII [`AttachedClientGuard`].
//! - [`protocol`]: Generic authenticated wire frames ([`AuthenticatedRequest`], [`DaemonRequest`],
//!   [`DaemonResponse`] / [`DaemonMessage`]), [`DaemonStatus`], [`DaemonRuntimeInfo`],
//!   [`SyncStatusSnapshot`], and [`ScopeMatchPolicy`].
//! - [`host`]: Generic [`DaemonHost`], [`DaemonHostConfig`], [`DaemonHostHandle`],
//!   [`DaemonBackend`], and [`ChannelDaemonBackend`].
//! - [`client`]: Authenticated [`ipc_roundtrip`], persistent streaming [`DaemonClient`] (with
//!   split reader/writer and channel bridge [`TuiDaemonChannels`]), and [`try_connect_tui_at`].
//! - [`lifecycle`]: [`is_daemon_alive_fast_at`], [`query_daemon_status_at`], [`ping_daemon_at`],
//!   [`nudge_daemon_at`], [`stop_daemon_at`], [`stop_daemon_if_incompatible_scope_at`], and
//!   [`ensure_daemon_started_at`].

pub mod client;
mod connection;
pub mod files;
pub mod framing;
pub mod host;
pub mod ipc;
pub mod lifecycle;
pub mod process;
pub mod protocol;

#[cfg(test)]
mod tests;

pub use client::{
    ipc_roundtrip, ipc_roundtrip_with_max_frame, try_connect_tui_at, DaemonClient,
    DaemonClientReader, DaemonClientWriter, TuiConnectOptions, TuiDaemonChannels,
};
pub use files::{
    cleanup_owned_state_file, cleanup_stale_files, ensure_parent, generate_ipc_secret,
    is_scope_compatible, read_json_or_clean, write_secret_file_atomic, DaemonPaths,
    StartupLockGuard, DEFAULT_LOCK_ACQUIRE_TIMEOUT, DEFAULT_LOCK_STALE_AGE,
};
pub use framing::{
    ipc_json_roundtrip, read_limited_line, read_limited_line_with_max, write_json_line,
    write_json_line_with_timeout, DEFAULT_IPC_WRITE_TIMEOUT, DEFAULT_MAX_IPC_FRAME_BYTES,
};
pub use host::{
    ChannelDaemonBackend, DaemonBackend, DaemonBindOutcome, DaemonHost, DaemonHostConfig,
    DaemonHostHandle, DEFAULT_BROADCAST_CAPACITY, DEFAULT_HANDSHAKE_TIMEOUT,
};
pub use ipc::{
    bind_ipc_listener, connect_ipc, dir_short_hash, fast_probe_error_proves_stale,
    is_stale_connect_error, probe_endpoint_fast, select_unix_socket_path,
    select_unix_socket_path_with_xdg, select_windows_pipe_name, BoundIpcListener, FastProbeResult,
    IpcListener, IpcStream, IpcTransportConfig, DEFAULT_FAST_TCP_PROBE_TIMEOUT,
    DEFAULT_IPC_CONNECT_TIMEOUT, DEFAULT_TUI_CONNECT_TIMEOUT,
};
pub use lifecycle::{
    auto_spawn_idle_shutdown, ensure_daemon_started_at, ensure_daemon_started_with_exit_handler,
    is_daemon_alive_fast_at, nudge_daemon_at, ping_daemon_at, query_daemon_status_at,
    query_daemon_status_with_timeout, stop_daemon_at, stop_daemon_if_incompatible_scope_at,
    stop_daemon_with_timeout, DaemonStartConfig, AUTO_SPAWN_ENV, AUTO_SPAWN_IDLE_SHUTDOWN,
    DEFAULT_MAX_STARTUP_POLL_INTERVAL,
};
pub use process::{
    configure_detached_command, spawn_detached, spawn_detached_self, wait_for_file_removal,
    AttachedClientGuard, DEFAULT_STARTUP_POLL_INTERVAL, DEFAULT_STARTUP_WAIT_TIMEOUT,
    DEFAULT_STOP_POLL_INTERVAL, DEFAULT_STOP_WAIT_TIMEOUT,
};
pub use protocol::{
    current_unix_timestamp, format_unix_rfc3339, now_rfc3339, AuthenticatedRequest, DaemonMessage,
    DaemonRequest, DaemonResponse, DaemonRuntimeInfo, DaemonStatus, ScopeMatchPolicy,
    SyncStatusSnapshot,
};
