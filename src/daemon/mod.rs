//! App-agnostic single-instance local IPC daemon primitives shared across BiteFoundry apps.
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

pub mod files;
pub mod framing;
pub mod ipc;
pub mod process;

pub use files::{
    cleanup_owned_state_file, cleanup_stale_files, ensure_parent, generate_ipc_secret,
    is_scope_compatible, read_json_or_clean, write_secret_file_atomic, DaemonPaths,
    StartupLockGuard, DEFAULT_LOCK_ACQUIRE_TIMEOUT, DEFAULT_LOCK_STALE_AGE,
};
pub use framing::{
    ipc_json_roundtrip, read_limited_line, read_limited_line_with_max, write_json_line,
    write_json_line_with_timeout, DEFAULT_IPC_WRITE_TIMEOUT, DEFAULT_MAX_IPC_FRAME_BYTES,
};
pub use ipc::{
    bind_ipc_listener, connect_ipc, dir_short_hash, fast_probe_error_proves_stale,
    is_stale_connect_error, probe_endpoint_fast, select_unix_socket_path,
    select_unix_socket_path_with_xdg, select_windows_pipe_name, BoundIpcListener, FastProbeResult,
    IpcListener, IpcStream, IpcTransportConfig, DEFAULT_FAST_TCP_PROBE_TIMEOUT,
    DEFAULT_IPC_CONNECT_TIMEOUT, DEFAULT_TUI_CONNECT_TIMEOUT,
};
pub use process::{
    configure_detached_command, spawn_detached, spawn_detached_self, wait_for_file_removal,
    AttachedClientGuard, DEFAULT_STARTUP_POLL_INTERVAL, DEFAULT_STARTUP_WAIT_TIMEOUT,
    DEFAULT_STOP_POLL_INTERVAL, DEFAULT_STOP_WAIT_TIMEOUT,
};
