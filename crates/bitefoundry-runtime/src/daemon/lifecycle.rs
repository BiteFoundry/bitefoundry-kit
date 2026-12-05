//! High-level daemon lifecycle helpers: fast liveness probing, status/ping/nudge queries,
//! graceful RPC shutdown, scope-mismatch replacement, and detached startup with bounded backoff.

use std::{
    future::Future,
    path::PathBuf,
    process::{Command, ExitStatus},
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use serde::Serialize;

use super::{
    client::ipc_roundtrip,
    files::{cleanup_stale_files, read_json_or_clean, DaemonPaths},
    ipc::{probe_endpoint_fast, FastProbeResult, IpcTransportConfig, DEFAULT_IPC_CONNECT_TIMEOUT},
    process::{
        configure_detached_command, wait_for_file_removal, DEFAULT_STARTUP_POLL_INTERVAL,
        DEFAULT_STARTUP_WAIT_TIMEOUT, DEFAULT_STOP_POLL_INTERVAL, DEFAULT_STOP_WAIT_TIMEOUT,
    },
    protocol::{DaemonRequest, DaemonResponse, DaemonRuntimeInfo, DaemonStatus, ScopeMatchPolicy},
};

/// Default upper bound for readiness polling backoff inside [`ensure_daemon_started_at`].
pub const DEFAULT_MAX_STARTUP_POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Environment variable set on daemons started through [`DaemonStartConfig::auto_spawned`].
pub const AUTO_SPAWN_ENV: &str = "BITEFOUNDRY_DAEMON_AUTO_SPAWNED";

/// Idle time without attached clients after which an auto-spawned daemon exits.
pub const AUTO_SPAWN_IDLE_SHUTDOWN: Duration = Duration::from_secs(20 * 60);

/// Returns [`AUTO_SPAWN_IDLE_SHUTDOWN`] when this process was auto-spawned (for
/// `DaemonHostConfig::with_idle_shutdown_after`), otherwise `None`.
pub fn auto_spawn_idle_shutdown() -> Option<Duration> {
    std::env::var_os(AUTO_SPAWN_ENV).map(|_| AUTO_SPAWN_IDLE_SHUTDOWN)
}

/// Configuration controlling detached daemon spawning and readiness verification in
/// [`ensure_daemon_started_at`].
#[derive(Debug, Clone)]
pub struct DaemonStartConfig {
    /// Executable path to spawn (`None` uses `std::env::current_exe()`).
    pub program: Option<PathBuf>,
    /// Arguments passed to the detached daemon process (default: `["daemon", "run"]`).
    pub args: Vec<String>,
    /// Extra environment variables applied to the detached daemon process.
    pub env: Vec<(String, String)>,
    /// Expected daemon version string; a running daemon with a different version is stopped and
    /// replaced.
    pub expected_version: Option<String>,
    /// Expected scope identifier; a running daemon with an incompatible scope is stopped and
    /// replaced.
    pub expected_scope: Option<String>,
    /// Scope compatibility policy applied when checking an existing daemon.
    pub scope_policy: ScopeMatchPolicy,
    /// Maximum total time to wait for a newly spawned daemon to respond to status checks.
    pub startup_timeout: Duration,
    /// Initial poll delay after spawning the daemon process.
    pub initial_poll_interval: Duration,
    /// Maximum poll delay ceiling under bounded exponential backoff.
    pub max_poll_interval: Duration,
}

impl Default for DaemonStartConfig {
    fn default() -> Self {
        Self {
            program: None,
            args: vec!["daemon".to_string(), "run".to_string()],
            env: Vec::new(),
            expected_version: None,
            expected_scope: None,
            scope_policy: ScopeMatchPolicy::Permissive,
            startup_timeout: DEFAULT_STARTUP_WAIT_TIMEOUT,
            initial_poll_interval: DEFAULT_STARTUP_POLL_INTERVAL,
            max_poll_interval: DEFAULT_MAX_STARTUP_POLL_INTERVAL,
        }
    }
}

impl DaemonStartConfig {
    /// Creates a [`DaemonStartConfig`] using `current_exe()` and `["daemon", "run"]`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Overrides the executable binary spawned when starting the daemon.
    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program = Some(program.into());
        self
    }

    /// Replaces the command-line arguments passed to the spawned daemon process.
    pub fn with_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    /// Appends an environment variable set on the spawned daemon child process.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Marks the spawned daemon as auto-spawned ([`AUTO_SPAWN_ENV`]) so it may exit after
    /// [`AUTO_SPAWN_IDLE_SHUTDOWN`] without attached clients.
    pub fn auto_spawned(self) -> Self {
        self.with_env(AUTO_SPAWN_ENV, "1")
    }

    /// Requires an already-running daemon to match `version`, replacing it otherwise.
    pub fn with_expected_version(mut self, version: impl Into<String>) -> Self {
        self.expected_version = Some(version.into());
        self
    }

    /// Requires an already-running daemon to be compatible with `scope`, replacing it otherwise.
    pub fn with_expected_scope(mut self, scope: Option<String>) -> Self {
        self.expected_scope = scope;
        self
    }

    /// Sets the [`ScopeMatchPolicy`] used when deciding whether an existing daemon is reusable.
    pub fn with_scope_policy(mut self, policy: ScopeMatchPolicy) -> Self {
        self.scope_policy = policy;
        self
    }

    /// Overrides the overall readiness wait timeout.
    pub fn with_startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    /// Overrides the initial and maximum readiness poll intervals.
    pub fn with_poll_backoff(mut self, initial: Duration, max: Duration) -> Self {
        let init = initial.max(Duration::from_millis(5));
        self.initial_poll_interval = init;
        self.max_poll_interval = max.max(init);
        self
    }

    fn is_reusable(&self, status: &DaemonStatus) -> bool {
        if !status.running {
            return false;
        }
        if let Some(ref expected_ver) = self.expected_version {
            if status.version.as_deref() != Some(expected_ver.as_str()) {
                return false;
            }
        }
        self.scope_policy
            .matches(self.expected_scope.as_deref(), status.scope.as_deref())
    }
}

/// Fast synchronous (<25ms) check whether a compatible daemon appears live at `paths`.
///
/// Automatically cleans up stale state/socket files when [`probe_endpoint_fast`] proves the
/// endpoint is dead.
pub fn is_daemon_alive_fast_at(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    expected_version: Option<&str>,
    expected_scope: Option<&str>,
    scope_policy: ScopeMatchPolicy,
) -> bool {
    let Some(info) = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file) else {
        return false;
    };
    if let Some(ver) = expected_version {
        if info.version != ver {
            return false;
        }
    }
    if !scope_policy.matches(expected_scope, info.scope.as_deref()) {
        return false;
    }

    match probe_endpoint_fast(transport, &info.transport, &info.endpoint) {
        FastProbeResult::Alive => true,
        FastProbeResult::Stale => {
            cleanup_stale_files(paths, Some(&info.transport), Some(&info.endpoint));
            false
        }
        FastProbeResult::BusyOrTransient => false,
    }
}

/// Queries live [`DaemonStatus`] over IPC using [`DEFAULT_IPC_CONNECT_TIMEOUT`], returning a
/// default (`running: false`) status if no daemon is running and cleaning up stale files if the
/// recorded endpoint is unreachable.
pub async fn query_daemon_status_at(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
) -> Result<DaemonStatus> {
    query_daemon_status_with_timeout(paths, transport, DEFAULT_IPC_CONNECT_TIMEOUT).await
}

/// Same as [`query_daemon_status_at`] with an explicit IPC timeout.
pub async fn query_daemon_status_with_timeout(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    timeout: Duration,
) -> Result<DaemonStatus> {
    match ipc_roundtrip::<(), (), ()>(paths, transport, DaemonRequest::Status, timeout).await? {
        Some(DaemonResponse::Status(status)) => Ok(status),
        _ => Ok(DaemonStatus::default()),
    }
}

/// Sends an authenticated [`DaemonRequest::Ping`] probe over IPC and returns `true` iff the
/// daemon replies with [`DaemonResponse::Pong`].
pub async fn ping_daemon_at(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    timeout: Duration,
) -> Result<bool> {
    Ok(matches!(
        ipc_roundtrip::<(), (), ()>(paths, transport, DaemonRequest::Ping, timeout).await?,
        Some(DaemonResponse::Pong)
    ))
}

/// Sends a one-shot [`DaemonRequest::Nudge`] containing an optional command and/or focus update
/// to a running daemon. Returns `true` if acknowledged with `ok: true`.
pub async fn nudge_daemon_at<Cmd, Focus>(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    cmd: Option<Cmd>,
    focus: Option<Focus>,
) -> Result<bool>
where
    Cmd: Serialize,
    Focus: Serialize,
{
    Ok(matches!(
        ipc_roundtrip::<Cmd, Focus, ()>(
            paths,
            transport,
            DaemonRequest::Nudge { cmd, focus },
            DEFAULT_IPC_CONNECT_TIMEOUT,
        )
        .await?,
        Some(DaemonResponse::Ack { ok: true, .. })
    ))
}

/// Gracefully stops the running daemon at `paths` via [`DaemonRequest::Shutdown`] and waits for
/// its state file to be removed, cleaning up stale files if the daemon was already dead.
///
/// Returns `Ok(true)` if a live daemon acknowledged shutdown, or `Ok(false)` if none was running.
pub async fn stop_daemon_at(paths: &DaemonPaths, transport: &IpcTransportConfig) -> Result<bool> {
    stop_daemon_with_timeout(
        paths,
        transport,
        DEFAULT_IPC_CONNECT_TIMEOUT,
        DEFAULT_STOP_WAIT_TIMEOUT,
    )
    .await
}

/// Same as [`stop_daemon_at`] with explicit RPC and exit-wait timeouts.
pub async fn stop_daemon_with_timeout(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    rpc_timeout: Duration,
    wait_timeout: Duration,
) -> Result<bool> {
    let Some(info) = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file) else {
        return Ok(false);
    };

    let ack =
        ipc_roundtrip::<(), (), ()>(paths, transport, DaemonRequest::Shutdown, rpc_timeout).await?;
    let was_running = matches!(ack, Some(DaemonResponse::Ack { ok: true, .. }));
    if !was_running {
        cleanup_stale_files(paths, Some(&info.transport), Some(&info.endpoint));
        return Ok(false);
    }

    let _ =
        wait_for_file_removal(&paths.state_file, wait_timeout, DEFAULT_STOP_POLL_INTERVAL).await;
    cleanup_stale_files(paths, Some(&info.transport), Some(&info.endpoint));
    Ok(true)
}

/// Stops a running daemon at `paths` only if its advertised scope is incompatible with
/// `expected_scope` under `scope_policy` (for example after `login` switched accounts).
pub async fn stop_daemon_if_incompatible_scope_at(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    expected_scope: &str,
    scope_policy: ScopeMatchPolicy,
) -> Result<bool> {
    let status = query_daemon_status_at(paths, transport).await?;
    if !status.running || scope_policy.matches(Some(expected_scope), status.scope.as_deref()) {
        return Ok(false);
    }
    stop_daemon_at(paths, transport).await
}

/// Ensures a compatible background daemon is running at `paths`.
///
/// 1. Queries live daemon status via [`query_daemon_status_at`]. If a live daemon matches
///    `config.expected_version` and `config.expected_scope`, returns its status immediately.
/// 2. If an incompatible daemon is running, stops it gracefully via [`stop_daemon_at`].
/// 3. Spawns a detached daemon process using `config.program` (or `current_exe()`), `config.args`,
///    and `config.env`, then polls readiness with bounded exponential backoff until healthy or
///    `config.startup_timeout` elapses.
pub async fn ensure_daemon_started_at(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    config: &DaemonStartConfig,
) -> Result<DaemonStatus> {
    ensure_daemon_started_with_exit_handler(paths, transport, config, |_| async { None }).await
}

/// Same as [`ensure_daemon_started_at`], allowing callers to inspect an unexpected non-zero early
/// child exit (e.g. to surface `"Not logged in. Run '<app> login' first."`).
pub async fn ensure_daemon_started_with_exit_handler<F, Fut>(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    config: &DaemonStartConfig,
    on_early_exit: F,
) -> Result<DaemonStatus>
where
    F: FnOnce(ExitStatus) -> Fut,
    Fut: Future<Output = Option<String>>,
{
    let current = query_daemon_status_at(paths, transport).await?;
    if current.running {
        if config.is_reusable(&current) {
            // An explicit (non-auto) start keeps a running auto-spawned daemon alive. Older
            // daemons reject the unknown request; the reply is ignored either way.
            if !config.env.iter().any(|(key, _)| key == AUTO_SPAWN_ENV) {
                let _ = ipc_roundtrip::<(), (), ()>(
                    paths,
                    transport,
                    DaemonRequest::DisableIdleShutdown,
                    DEFAULT_IPC_CONNECT_TIMEOUT,
                )
                .await;
            }
            return Ok(current);
        }
        let _ = stop_daemon_at(paths, transport).await?;
    }

    let program = match config.program {
        Some(ref exe) => exe.clone(),
        None => std::env::current_exe().context("Failed to determine current executable path")?,
    };
    let mut cmd = Command::new(&program);
    cmd.args(&config.args);
    for (k, v) in &config.env {
        cmd.env(k, v);
    }
    configure_detached_command(&mut cmd);

    let mut child = cmd.spawn().with_context(|| {
        format!(
            "Failed to spawn detached daemon process: {}",
            program.display()
        )
    })?;

    let mut exit_handler = Some(on_early_exit);
    let deadline = Instant::now() + config.startup_timeout;
    let mut poll = config.initial_poll_interval.max(Duration::from_millis(5));
    let max_poll = config.max_poll_interval.max(poll);

    while Instant::now() < deadline {
        let status = query_daemon_status_at(paths, transport).await?;
        if status.running {
            return Ok(status);
        }
        if let Ok(Some(exit)) = child.try_wait() {
            if !exit.success() {
                if let Some(handler) = exit_handler.take() {
                    if let Some(custom_msg) = handler(exit).await {
                        bail!("{custom_msg}");
                    }
                }
                bail!("Background daemon exited unexpectedly (exit: {exit})");
            }
        }
        tokio::time::sleep(poll).await;
        let next_ms = (poll.as_millis() as u64).saturating_mul(3) / 2;
        poll = Duration::from_millis(next_ms.max(poll.as_millis() as u64 + 1)).min(max_poll);
    }

    let final_status = query_daemon_status_at(paths, transport).await?;
    if final_status.running {
        return Ok(final_status);
    }
    bail!(
        "Background daemon startup timed out ({}ms)",
        config.startup_timeout.as_millis()
    )
}
