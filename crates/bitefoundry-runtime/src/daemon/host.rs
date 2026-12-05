//! Generic single-instance local IPC [`DaemonHost`] with authenticated request/response RPCs,
//! concurrent broadcast event streaming to attached TUI clients, stale runtime/socket cleanup,
//! and graceful `Shutdown` + `Ctrl+C`/`SIGTERM` teardown.

use std::{
    marker::PhantomData,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use anyhow::{bail, Result};
use serde::{de::DeserializeOwned, Serialize};
use tokio::sync::{broadcast, mpsc, watch};

use super::{
    connection::{handle_client_connection, ConnectionContext},
    files::{
        cleanup_owned_state_file, cleanup_stale_files, generate_ipc_secret, read_json_or_clean,
        write_secret_file_atomic, DaemonPaths, StartupLockGuard,
    },
    framing::DEFAULT_MAX_IPC_FRAME_BYTES,
    ipc::{bind_ipc_listener, IpcListener, IpcTransportConfig},
    lifecycle::query_daemon_status_at,
    protocol::{
        current_unix_timestamp, format_unix_rfc3339, DaemonRuntimeInfo, DaemonStatus,
        SyncStatusSnapshot,
    },
};

/// Default broadcast channel capacity for live event fanout to subscribed TUI clients.
pub const DEFAULT_BROADCAST_CAPACITY: usize = 256;
/// Default timeout for a newly accepted client to send its initial authenticated request frame.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// Configuration for binding and running a [`DaemonHost`].
#[derive(Debug, Clone)]
pub struct DaemonHostConfig {
    /// State and startup-lock paths owned by this daemon instance.
    pub paths: DaemonPaths,
    /// Platform IPC transport configuration (Windows Named Pipe / Unix Socket / loopback TCP).
    pub transport: IpcTransportConfig,
    /// Semantic version string advertised in `DaemonRuntimeInfo` and `DaemonStatus`.
    pub version: String,
    /// Optional scope identifier (e.g. `user_id`, `workspace_id`, `profile`, `vault_id`).
    pub scope: Option<String>,
    /// Optional app-specific metadata stored in `DaemonRuntimeInfo::extra`.
    pub runtime_extra: serde_json::Value,
    /// Broadcast ring-buffer capacity for subscribed event clients (default `256`).
    pub broadcast_capacity: usize,
    /// Maximum permitted JSON-line frame length in bytes (default `4 MiB`).
    pub max_frame_bytes: usize,
    /// Whether [`DaemonHost::serve`] installs `Ctrl+C` / `SIGTERM` shutdown listeners (default `true`).
    pub enable_signals: bool,
    /// Exits [`DaemonHost::serve`] after this long with no attached clients and no new
    /// connections (default `None`: never).
    pub idle_shutdown_after: Option<Duration>,
}

impl DaemonHostConfig {
    /// Creates a new [`DaemonHostConfig`] with standard defaults.
    pub fn new(
        paths: DaemonPaths,
        transport: IpcTransportConfig,
        version: impl Into<String>,
    ) -> Self {
        Self {
            paths,
            transport,
            version: version.into(),
            scope: None,
            runtime_extra: serde_json::Value::Null,
            broadcast_capacity: DEFAULT_BROADCAST_CAPACITY,
            max_frame_bytes: DEFAULT_MAX_IPC_FRAME_BYTES,
            enable_signals: true,
            idle_shutdown_after: None,
        }
    }

    /// Sets the daemon's advertised scope identifier.
    pub fn with_scope(mut self, scope: Option<String>) -> Self {
        self.scope = scope;
        self
    }

    /// Sets optional app-specific metadata persisted in `DaemonRuntimeInfo::extra`.
    pub fn with_runtime_extra(mut self, extra: serde_json::Value) -> Self {
        self.runtime_extra = extra;
        self
    }

    /// Overrides the event broadcast ring-buffer capacity (clamped to at least `1`).
    pub fn with_broadcast_capacity(mut self, capacity: usize) -> Self {
        self.broadcast_capacity = capacity.max(1);
        self
    }

    /// Overrides the maximum permitted incoming JSON-line frame size in bytes (clamped to >= `64`).
    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes.max(64);
        self
    }

    /// Enables or disables `Ctrl+C` / `SIGTERM` handling (set to `false` in unit/integration tests).
    pub fn with_signals(mut self, enable_signals: bool) -> Self {
        self.enable_signals = enable_signals;
        self
    }

    /// Sets the idle period after which the daemon exits (e.g. [`super::auto_spawn_idle_shutdown`]).
    pub fn with_idle_shutdown_after(mut self, after: Option<Duration>) -> Self {
        self.idle_shutdown_after = after;
        self
    }
}

/// Application-specific hooks invoked by [`DaemonHost`] to bridge local IPC traffic to an
/// application's sync engine and storage layer.
pub trait DaemonBackend<Cmd, Focus, Ev>: Send + Sync + 'static
where
    Cmd: Send + 'static,
    Focus: Send + 'static,
    Ev: Clone + Send + 'static,
{
    /// Handles a command arriving from a one-shot RPC (`Command` / `Nudge`) or a subscribed TUI
    /// stream. Returning `Err(message)` reports `Ack { ok: false, error: Some(message) }` to the
    /// sender in both cases; subscribed streams get no reply for successful commands.
    fn on_command(&self, _cmd: Cmd) -> std::result::Result<(), String> {
        Ok(())
    }

    /// Handles a focus update arriving from a one-shot RPC (`client_id == None`) or a subscribed
    /// TUI client (`client_id == Some(id)`).
    fn on_focus(&self, _client_id: Option<u64>, _focus: Focus) {}

    /// Updates mutable sync status fields whenever an event is published through [`DaemonHost`].
    fn apply_event_to_status(&self, _event: &Ev, _status: &mut SyncStatusSnapshot) {}

    /// Optionally enriches or customizes a [`DaemonStatus`] snapshot before it is returned to a
    /// caller (e.g. populating `status.extra`).
    fn populate_status_extra(&self, _status: &mut DaemonStatus) {}

    /// Invoked on a blocking worker thread immediately after a new TUI subscriber completes its
    /// `Subscribe` handshake. Any returned events are replayed directly to that subscriber.
    fn on_client_attached(&self, _client_id: u64, _status: &DaemonStatus) -> Vec<Ev> {
        Vec::new()
    }

    /// Invoked whenever a subscribed TUI client disconnects (`remaining_clients == 0` indicates
    /// the last attached client has disconnected).
    fn on_client_detached(&self, _client_id: u64, _remaining_clients: usize) {}

    /// Invoked on a blocking worker thread when a subscribed client lags behind the broadcast
    /// ring buffer and misses `skipped` events. Any returned events are sent to catch the client
    /// up from local storage.
    fn on_subscriber_lagged(&self, _skipped: u64) -> Vec<Ev> {
        Vec::new()
    }

    /// Invoked once when the daemon begins tearing down (via `Shutdown` RPC, OS signal, or
    /// [`DaemonHostHandle::request_shutdown`]).
    fn on_shutdown(&self) {}
}

type ShutdownCommandFactory<Cmd> = Arc<dyn Fn() -> Cmd + Send + Sync>;

/// Ready-to-use channel-driven [`DaemonBackend`] forwarding commands to an `mpsc` channel and
/// focus updates to a `watch` channel.
pub struct ChannelDaemonBackend<Cmd, Focus, Ev> {
    cmd_tx: mpsc::UnboundedSender<Cmd>,
    focus_tx: watch::Sender<Focus>,
    shutdown_cmd: Option<ShutdownCommandFactory<Cmd>>,
    _ev: PhantomData<fn() -> Ev>,
}

impl<Cmd, Focus, Ev> ChannelDaemonBackend<Cmd, Focus, Ev> {
    /// Creates a new [`ChannelDaemonBackend`] forwarding incoming commands to `cmd_tx` and focus
    /// updates to `focus_tx`.
    pub fn new(cmd_tx: mpsc::UnboundedSender<Cmd>, focus_tx: watch::Sender<Focus>) -> Self {
        Self {
            cmd_tx,
            focus_tx,
            shutdown_cmd: None,
            _ev: PhantomData,
        }
    }

    /// Configures a command sent to `cmd_tx` when [`DaemonBackend::on_shutdown`] runs.
    pub fn with_shutdown_command<F>(mut self, factory: F) -> Self
    where
        F: Fn() -> Cmd + Send + Sync + 'static,
    {
        self.shutdown_cmd = Some(Arc::new(factory));
        self
    }
}

impl<Cmd, Focus, Ev> DaemonBackend<Cmd, Focus, Ev> for ChannelDaemonBackend<Cmd, Focus, Ev>
where
    Cmd: Send + 'static,
    Focus: Send + Sync + 'static,
    Ev: Clone + Send + 'static,
{
    fn on_command(&self, cmd: Cmd) -> std::result::Result<(), String> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| "sync command channel closed".to_string())
    }

    fn on_focus(&self, _client_id: Option<u64>, focus: Focus) {
        let _ = self.focus_tx.send(focus);
    }

    fn on_shutdown(&self) {
        if let Some(ref factory) = self.shutdown_cmd {
            let _ = self.cmd_tx.send(factory());
        }
    }
}

/// Outcome of [`DaemonHost::try_bind`].
pub enum DaemonBindOutcome<Cmd, Focus, Ev, B>
where
    Cmd: Send + 'static,
    Focus: Send + 'static,
    Ev: Clone + Send + 'static,
    B: DaemonBackend<Cmd, Focus, Ev>,
{
    /// This process acquired single-instance ownership, bound the IPC listener, and wrote its
    /// `0600` runtime state file.
    Bound(Box<DaemonHost<Cmd, Focus, Ev, B>>),
    /// Another live daemon is already serving `config.paths`.
    AlreadyRunning(Box<DaemonStatus>),
}

pub(super) struct SharedHostState {
    pid: u32,
    version: String,
    transport: String,
    endpoint: String,
    scope: Option<String>,
    pub(super) secret: String,
    started_at: String,
    started_instant: Instant,
    pub(super) attached_clients: Arc<AtomicUsize>,
    pub(super) next_client_id: AtomicU64,
    sync_status: Mutex<SyncStatusSnapshot>,
    /// Milliseconds since `started_instant` at the last accepted connection or detach.
    last_activity_ms: AtomicU64,
    pub(super) idle_exit_disabled: AtomicBool,
}

impl SharedHostState {
    fn new(info: &DaemonRuntimeInfo, started_instant: Instant) -> Self {
        Self {
            pid: info.pid,
            version: info.version.clone(),
            transport: info.transport.clone(),
            endpoint: info.endpoint.clone(),
            scope: info.scope.clone(),
            secret: info.secret.clone(),
            started_at: info.started_at.clone(),
            started_instant,
            attached_clients: Arc::new(AtomicUsize::new(0)),
            next_client_id: AtomicU64::new(1),
            sync_status: Mutex::new(SyncStatusSnapshot::default()),
            last_activity_ms: AtomicU64::new(0),
            idle_exit_disabled: AtomicBool::new(false),
        }
    }

    fn elapsed_ms(&self) -> u64 {
        self.started_instant.elapsed().as_millis() as u64
    }

    pub(super) fn touch(&self) {
        self.last_activity_ms
            .store(self.elapsed_ms(), Ordering::Relaxed);
    }

    pub(super) fn idle_for(&self) -> Duration {
        let last = self.last_activity_ms.load(Ordering::Relaxed);
        Duration::from_millis(self.elapsed_ms().saturating_sub(last))
    }

    pub(super) fn snapshot_status(&self) -> DaemonStatus {
        let guard = self
            .sync_status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        DaemonStatus {
            running: true,
            pid: Some(self.pid),
            version: Some(self.version.clone()),
            transport: Some(self.transport.clone()),
            endpoint: Some(self.endpoint.clone()),
            scope: self.scope.clone(),
            started_at: Some(self.started_at.clone()),
            uptime_secs: Some(self.started_instant.elapsed().as_secs()),
            attached_clients: self.attached_clients.load(Ordering::SeqCst),
            sync_busy: guard.sync_busy,
            sync_summary: guard.sync_summary.clone(),
            last_sync_at: guard.last_sync_at.clone(),
            last_error: guard.last_error.clone(),
            extra: guard.extra.clone(),
        }
    }
}

struct OwnedRuntimeGuard {
    paths: DaemonPaths,
    secret: String,
    unix_socket_path: Option<PathBuf>,
}

impl Drop for OwnedRuntimeGuard {
    fn drop(&mut self) {
        cleanup_owned_state_file::<DaemonRuntimeInfo, _>(
            &self.paths,
            &self.secret,
            |i| &i.secret,
            self.unix_socket_path.as_deref(),
        );
    }
}

type EventStatusHook<Ev> = Arc<dyn Fn(&Ev, &mut SyncStatusSnapshot) + Send + Sync>;
type StatusExtraHook = Arc<dyn Fn(&mut DaemonStatus) + Send + Sync>;

/// Cloneable control handle to a live [`DaemonHost`] for publishing events, updating status
/// metadata, querying snapshots, or triggering graceful shutdown from background tasks.
pub struct DaemonHostHandle<Ev> {
    shared: Arc<SharedHostState>,
    broadcast_tx: broadcast::Sender<Ev>,
    shutdown_tx: watch::Sender<bool>,
    on_event: EventStatusHook<Ev>,
    populate_extra: StatusExtraHook,
}

impl<Ev> Clone for DaemonHostHandle<Ev> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            broadcast_tx: self.broadcast_tx.clone(),
            shutdown_tx: self.shutdown_tx.clone(),
            on_event: Arc::clone(&self.on_event),
            populate_extra: Arc::clone(&self.populate_extra),
        }
    }
}

impl<Ev: Clone + Send + 'static> DaemonHostHandle<Ev> {
    /// Updates shared sync status via the backend's `apply_event_to_status` hook and broadcasts
    /// `event` to every currently attached streaming TUI subscriber.
    pub fn publish_event(&self, event: Ev) {
        {
            let mut guard = self
                .shared
                .sync_status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (self.on_event)(&event, &mut guard);
        }
        let _ = self.broadcast_tx.send(event);
    }

    /// Mutates the shared [`SyncStatusSnapshot`] directly (useful for out-of-band status updates
    /// such as multi-site sync summaries or note index counts).
    pub fn update_status(&self, f: impl FnOnce(&mut SyncStatusSnapshot)) {
        let mut guard = self
            .shared
            .sync_status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard);
    }

    /// Returns a live [`DaemonStatus`] snapshot reflecting uptime, attached client count, and
    /// sync status.
    pub fn status(&self) -> DaemonStatus {
        let mut status = self.shared.snapshot_status();
        (self.populate_extra)(&mut status);
        status
    }

    /// Signals the [`DaemonHost`] accept loop and all attached subscribers to shut down cleanly.
    pub fn request_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Returns `true` if shutdown has been requested.
    pub fn is_shutting_down(&self) -> bool {
        *self.shutdown_tx.borrow()
    }
}

/// Generic single-instance local IPC daemon host.
pub struct DaemonHost<Cmd, Focus, Ev, B>
where
    Cmd: Send + 'static,
    Focus: Send + 'static,
    Ev: Clone + Send + 'static,
    B: DaemonBackend<Cmd, Focus, Ev>,
{
    info: DaemonRuntimeInfo,
    listener: IpcListener,
    shared: Arc<SharedHostState>,
    backend: Arc<B>,
    broadcast_tx: broadcast::Sender<Ev>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    max_frame_bytes: usize,
    enable_signals: bool,
    idle_shutdown_after: Option<Duration>,
    _runtime_guard: OwnedRuntimeGuard,
    _types: PhantomData<fn(Cmd, Focus)>,
}

impl<Cmd, Focus, Ev, B> DaemonHost<Cmd, Focus, Ev, B>
where
    Cmd: DeserializeOwned + Send + 'static,
    Focus: DeserializeOwned + Send + 'static,
    Ev: Clone + Serialize + Send + 'static,
    B: DaemonBackend<Cmd, Focus, Ev>,
{
    /// Acquires the single-instance startup lock, cleans up stale runtime/socket files if any
    /// previous daemon died, binds the local IPC listener, and persists the `0600` runtime info
    /// file.
    ///
    /// Returns [`DaemonBindOutcome::AlreadyRunning`] if another live daemon is already serving
    /// `config.paths`.
    pub async fn try_bind(
        config: DaemonHostConfig,
        backend: B,
    ) -> Result<DaemonBindOutcome<Cmd, Focus, Ev, B>> {
        let lock_guard = StartupLockGuard::acquire(&config.paths.lock_file).await?;

        if let Some(existing) = read_json_or_clean::<DaemonRuntimeInfo>(&config.paths.state_file) {
            let status = query_daemon_status_at(&config.paths, &config.transport).await?;
            if status.running {
                return Ok(DaemonBindOutcome::AlreadyRunning(Box::new(status)));
            }
            cleanup_stale_files(
                &config.paths,
                Some(&existing.transport),
                Some(&existing.endpoint),
            );
        }

        let bound = bind_ipc_listener(&config.transport, &config.paths.dir).await?;
        let started_at_unix = current_unix_timestamp();
        let info = DaemonRuntimeInfo {
            pid: std::process::id(),
            version: config.version,
            transport: bound.transport,
            endpoint: bound.endpoint,
            secret: generate_ipc_secret(),
            scope: config.scope,
            started_at_unix,
            started_at: format_unix_rfc3339(started_at_unix),
            extra: config.runtime_extra,
        };

        let serialized = serde_json::to_vec_pretty(&info)?;
        let runtime_guard = OwnedRuntimeGuard {
            paths: config.paths.clone(),
            secret: info.secret.clone(),
            unix_socket_path: bound.unix_socket_path,
        };
        if let Err(err) = write_secret_file_atomic(&config.paths.state_file, &serialized) {
            drop(runtime_guard);
            backend.on_shutdown();
            return Err(err);
        }
        drop(lock_guard);

        let shared = Arc::new(SharedHostState::new(&info, Instant::now()));
        let (broadcast_tx, _) = broadcast::channel::<Ev>(config.broadcast_capacity.max(1));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        Ok(DaemonBindOutcome::Bound(Box::new(Self {
            info,
            listener: bound.listener,
            shared,
            backend: Arc::new(backend),
            broadcast_tx,
            shutdown_tx,
            shutdown_rx,
            max_frame_bytes: config.max_frame_bytes.max(64),
            enable_signals: config.enable_signals,
            idle_shutdown_after: config.idle_shutdown_after,
            _runtime_guard: runtime_guard,
            _types: PhantomData,
        })))
    }

    /// Same as [`Self::try_bind`], returning an error if another live daemon is already running.
    pub async fn bind(config: DaemonHostConfig, backend: B) -> Result<Self> {
        match Self::try_bind(config, backend).await? {
            DaemonBindOutcome::Bound(host) => Ok(*host),
            DaemonBindOutcome::AlreadyRunning(status) => {
                bail!(
                    "Daemon is already running (pid={}, endpoint={})",
                    status.pid.unwrap_or(0),
                    status.endpoint.as_deref().unwrap_or("unknown"),
                )
            }
        }
    }

    /// Returns the persisted [`DaemonRuntimeInfo`] for this running instance.
    pub fn info(&self) -> &DaemonRuntimeInfo {
        &self.info
    }

    /// Returns a live [`DaemonStatus`] snapshot for this daemon.
    pub fn status(&self) -> DaemonStatus {
        let mut status = self.shared.snapshot_status();
        self.backend.populate_status_extra(&mut status);
        status
    }

    /// Returns a cloneable [`DaemonHostHandle`] for publishing events and controlling shutdown.
    pub fn handle(&self) -> DaemonHostHandle<Ev> {
        let backend_ev = Arc::clone(&self.backend);
        let backend_status = Arc::clone(&self.backend);
        DaemonHostHandle {
            shared: Arc::clone(&self.shared),
            broadcast_tx: self.broadcast_tx.clone(),
            shutdown_tx: self.shutdown_tx.clone(),
            on_event: Arc::new(move |ev, status| backend_ev.apply_event_to_status(ev, status)),
            populate_extra: Arc::new(move |status| backend_status.populate_status_extra(status)),
        }
    }

    /// Serves incoming local IPC connections until a `Shutdown` RPC, [`DaemonHostHandle::request_shutdown`],
    /// or `Ctrl+C`/`SIGTERM` (when `enable_signals` is `true`) occurs.
    pub async fn serve(self) -> Result<()> {
        self.serve_inner(None).await
    }

    /// Serves incoming local IPC connections while concurrently fanning out events from
    /// `events_rx` to all subscribed clients and [`DaemonBackend::apply_event_to_status`].
    pub async fn serve_with_events(self, events_rx: mpsc::UnboundedReceiver<Ev>) -> Result<()> {
        self.serve_inner(Some(events_rx)).await
    }

    async fn serve_inner(mut self, events_rx: Option<mpsc::UnboundedReceiver<Ev>>) -> Result<()> {
        let fanout_handle = events_rx.map(|mut rx| {
            let handle = self.handle();
            let mut fanout_shutdown = self.shutdown_rx.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = fanout_shutdown.changed() => {
                            if *fanout_shutdown.borrow() {
                                break;
                            }
                        }
                        maybe_ev = rx.recv() => {
                            match maybe_ev {
                                Some(ev) => handle.publish_event(ev),
                                None => break,
                            }
                        }
                    }
                }
            })
        });

        let mut signal_fut = if self.enable_signals {
            Some(Box::pin(wait_for_shutdown_signal()))
        } else {
            None
        };

        let idle_after = self.idle_shutdown_after;
        loop {
            if *self.shutdown_rx.borrow() {
                break;
            }
            let idle_wait = idle_after.map(|t| t.saturating_sub(self.shared.idle_for()).max(t / 4));
            tokio::select! {
                _ = self.shutdown_rx.changed() => {
                    if *self.shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = async {
                    if let Some(fut) = signal_fut.as_mut() {
                        fut.await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                }, if signal_fut.is_some() => {
                    let _ = self.shutdown_tx.send(true);
                    break;
                }
                _ = tokio::time::sleep(idle_wait.unwrap_or_default()), if idle_wait.is_some() => {
                    if self.shared.attached_clients.load(Ordering::SeqCst) == 0
                        && !self.shared.idle_exit_disabled.load(Ordering::SeqCst)
                        && idle_after.is_some_and(|t| self.shared.idle_for() >= t)
                    {
                        let _ = self.shutdown_tx.send(true);
                        break;
                    }
                }
                accept_res = self.listener.accept() => {
                    match accept_res {
                        Ok(stream) => {
                            self.shared.touch();
                            let ctx = ConnectionContext {
                                shared: Arc::clone(&self.shared),
                                backend: Arc::clone(&self.backend),
                                broadcast_tx: self.broadcast_tx.clone(),
                                shutdown_tx: self.shutdown_tx.clone(),
                                shutdown_rx: self.shutdown_rx.clone(),
                                max_frame_bytes: self.max_frame_bytes,
                            };
                            tokio::spawn(async move {
                                let _ = handle_client_connection::<Cmd, Focus, Ev, B>(stream, ctx).await;
                            });
                        }
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(20)).await;
                        }
                    }
                }
            }
        }

        if let Some(handle) = fanout_handle {
            handle.abort();
        }
        // Close the IPC listener before removing the state file so a restarting daemon can
        // immediately re-bind the Windows first_pipe_instance or Unix socket once the state file
        // disappears.
        drop(self.listener);
        self.backend.on_shutdown();
        drop(self._runtime_guard);
        Ok(())
    }
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let ctrl_c = tokio::signal::ctrl_c();
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                tokio::select! {
                    _ = ctrl_c => {}
                    _ = sigterm.recv() => {}
                }
            }
            Err(_) => {
                let _ = ctrl_c.await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
