//! Local IPC RPC roundtrip helper and persistent streaming [`DaemonClient`] for TUI sessions.

use std::{marker::PhantomData, time::Duration};

use anyhow::{anyhow, Context, Result};
use serde::{de::DeserializeOwned, Serialize};
use tokio::{
    io::{BufReader, ReadHalf, WriteHalf},
    sync::{mpsc, watch},
};

use super::{
    files::{cleanup_stale_files, read_json_or_clean, DaemonPaths},
    framing::{
        read_limited_line_with_max, serialize_json_line, write_json_line_with_timeout,
        write_raw_line_with_timeout, DEFAULT_IPC_WRITE_TIMEOUT, DEFAULT_MAX_IPC_FRAME_BYTES,
    },
    ipc::{
        connect_ipc, is_stale_connect_error, IpcStream, IpcTransportConfig,
        DEFAULT_TUI_CONNECT_TIMEOUT,
    },
    protocol::{
        AuthenticatedRequest, DaemonRequest, DaemonResponse, DaemonRuntimeInfo, DaemonStatus,
        ScopeMatchPolicy,
    },
};

/// Connects to the daemon recorded in `paths.state_file`, sends one authenticated
/// [`DaemonRequest`], and reads a single [`DaemonResponse`] within `timeout` using
/// [`DEFAULT_MAX_IPC_FRAME_BYTES`].
///
/// Returns `Ok(None)` when no state file exists, the endpoint is unreachable/stale (cleaning up
/// stale runtime and socket files automatically), or the roundtrip times out or closes early.
pub async fn ipc_roundtrip<Cmd, Focus, Ev>(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    request: DaemonRequest<Cmd, Focus>,
    timeout: Duration,
) -> Result<Option<DaemonResponse<Ev>>>
where
    Cmd: Serialize,
    Focus: Serialize,
    Ev: DeserializeOwned,
{
    ipc_roundtrip_with_max_frame(
        paths,
        transport,
        request,
        timeout,
        DEFAULT_MAX_IPC_FRAME_BYTES,
    )
    .await
}

/// Same as [`ipc_roundtrip`] with an explicit maximum response frame size in bytes.
pub async fn ipc_roundtrip_with_max_frame<Cmd, Focus, Ev>(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    request: DaemonRequest<Cmd, Focus>,
    timeout: Duration,
    max_frame_bytes: usize,
) -> Result<Option<DaemonResponse<Ev>>>
where
    Cmd: Serialize,
    Focus: Serialize,
    Ev: DeserializeOwned,
{
    let Some(info) = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file) else {
        return Ok(None);
    };

    let stream = match connect_ipc(transport, &info.transport, &info.endpoint, timeout).await {
        Ok(s) => s,
        Err(err) => {
            if is_stale_connect_error(&err) {
                cleanup_stale_files(paths, Some(&info.transport), Some(&info.endpoint));
            }
            return Ok(None);
        }
    };

    let (read_half, mut write_half) = tokio::io::split(stream);
    let auth_frame = AuthenticatedRequest {
        secret: info.secret,
        request,
    };
    if write_json_line_with_timeout(&mut write_half, &auth_frame, timeout)
        .await
        .is_err()
    {
        return Ok(None);
    }

    let mut reader = BufReader::new(read_half);
    match tokio::time::timeout(
        timeout,
        read_limited_line_with_max(&mut reader, max_frame_bytes),
    )
    .await
    {
        Ok(Ok(Some(line))) => match serde_json::from_str::<DaemonResponse<Ev>>(&line) {
            Ok(resp) => Ok(Some(resp)),
            Err(_) => Ok(None),
        },
        _ => Ok(None),
    }
}

/// Options controlling version/scope compatibility and timeouts when attaching a TUI client
/// via [`try_connect_tui_at`].
#[derive(Debug, Clone)]
pub struct TuiConnectOptions<'a> {
    /// Required daemon version string (skipped when `None`).
    pub expected_version: Option<&'a str>,
    /// Expected account/profile/workspace/vault scope (skipped when `None`).
    pub expected_scope: Option<&'a str>,
    /// Policy used to evaluate `expected_scope` against `DaemonRuntimeInfo::scope`.
    pub scope_policy: ScopeMatchPolicy,
    /// Connect + subscribe handshake timeout (defaults to [`DEFAULT_TUI_CONNECT_TIMEOUT`]).
    pub timeout: Duration,
    /// Maximum allowed incoming frame size in bytes (defaults to [`DEFAULT_MAX_IPC_FRAME_BYTES`]).
    pub max_frame_bytes: usize,
}

impl Default for TuiConnectOptions<'_> {
    fn default() -> Self {
        Self {
            expected_version: None,
            expected_scope: None,
            scope_policy: ScopeMatchPolicy::Permissive,
            timeout: DEFAULT_TUI_CONNECT_TIMEOUT,
            max_frame_bytes: DEFAULT_MAX_IPC_FRAME_BYTES,
        }
    }
}

impl<'a> TuiConnectOptions<'a> {
    /// Creates default [`TuiConnectOptions`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Requires the running daemon's `version` to match `version`.
    pub fn with_version(mut self, version: &'a str) -> Self {
        self.expected_version = Some(version);
        self
    }

    /// Sets the expected daemon scope (e.g. `user_id`, `profile`, `workspace_id`).
    pub fn with_scope(mut self, scope: Option<&'a str>) -> Self {
        self.expected_scope = scope;
        self
    }

    /// Configures how `expected_scope` is compared against the daemon's advertised scope.
    pub fn with_scope_policy(mut self, policy: ScopeMatchPolicy) -> Self {
        self.scope_policy = policy;
        self
    }

    /// Overrides the handshake timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Overrides the maximum frame size accepted on the stream.
    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }
}

/// Read half of a split [`DaemonClient`].
pub struct DaemonClientReader<Ev> {
    reader: BufReader<ReadHalf<IpcStream>>,
    max_frame_bytes: usize,
    _ev: PhantomData<fn() -> Ev>,
}

impl<Ev: DeserializeOwned> DaemonClientReader<Ev> {
    /// Reads the next [`DaemonResponse`] frame from the daemon, returning `Ok(None)` on clean EOF.
    pub async fn recv_frame(&mut self) -> Result<Option<DaemonResponse<Ev>>> {
        let Some(raw) = read_limited_line_with_max(&mut self.reader, self.max_frame_bytes)
            .await
            .context("Failed to read daemon IPC frame")?
        else {
            return Ok(None);
        };
        let frame = serde_json::from_str::<DaemonResponse<Ev>>(&raw)
            .context("Failed to decode daemon IPC frame")?;
        Ok(Some(frame))
    }

    /// Reads until the next [`DaemonResponse::Event`] arrives, silently skipping keepalive
    /// [`DaemonResponse::Pong`] and control replies, returning `Ok(None)` on clean EOF and `Err`
    /// on protocol errors or [`DaemonResponse::Error`].
    pub async fn recv_event(&mut self) -> Result<Option<Ev>> {
        loop {
            match self.recv_frame().await? {
                Some(DaemonResponse::Event(ev)) => return Ok(Some(ev)),
                Some(DaemonResponse::Error { message }) => {
                    return Err(anyhow!("Daemon stream error: {message}"));
                }
                Some(_) => continue,
                None => return Ok(None),
            }
        }
    }
}

/// Write half of a split [`DaemonClient`].
pub struct DaemonClientWriter<Cmd, Focus = ()> {
    writer: WriteHalf<IpcStream>,
    _types: PhantomData<fn(Cmd, Focus)>,
}

impl<Cmd, Focus> DaemonClientWriter<Cmd, Focus>
where
    Cmd: Serialize,
    Focus: Serialize,
{
    /// Sends a command frame to the daemon.
    pub async fn send_command(&mut self, cmd: Cmd) -> Result<()> {
        let bytes = serialize_json_line(&DaemonRequest::<Cmd, Focus>::Command { cmd })?;
        write_raw_line_with_timeout(&mut self.writer, bytes, DEFAULT_IPC_WRITE_TIMEOUT).await
    }

    /// Sends a focus update frame to the daemon.
    pub async fn set_focus(&mut self, focus: Focus) -> Result<()> {
        let bytes = serialize_json_line(&DaemonRequest::<Cmd, Focus>::SetFocus { focus })?;
        write_raw_line_with_timeout(&mut self.writer, bytes, DEFAULT_IPC_WRITE_TIMEOUT).await
    }

    /// Sends a combined nudge frame (optional command and/or focus) to the daemon.
    pub async fn send_nudge(&mut self, cmd: Option<Cmd>, focus: Option<Focus>) -> Result<()> {
        let bytes = serialize_json_line(&DaemonRequest::<Cmd, Focus>::Nudge { cmd, focus })?;
        write_raw_line_with_timeout(&mut self.writer, bytes, DEFAULT_IPC_WRITE_TIMEOUT).await
    }

    /// Sends a lightweight keepalive [`DaemonRequest::Ping`] frame to the daemon.
    pub async fn ping(&mut self) -> Result<()> {
        let bytes = serialize_json_line(&DaemonRequest::<Cmd, Focus>::Ping)?;
        write_raw_line_with_timeout(&mut self.writer, bytes, DEFAULT_IPC_WRITE_TIMEOUT).await
    }
}

/// Channel-backed handle created by [`DaemonClient::into_channels`] for direct integration with
/// TUI `SyncController` and event loops.
pub struct TuiDaemonChannels<Cmd, Focus, Ev> {
    /// Initial [`DaemonStatus`] returned when the subscription was accepted.
    pub status: DaemonStatus,
    /// Focus watch sender whose updates are forwarded over IPC as [`DaemonRequest::SetFocus`].
    pub focus_tx: watch::Sender<Focus>,
    /// Command sender whose items (passing the caller's filter) are forwarded as
    /// [`DaemonRequest::Command`].
    pub cmd_tx: mpsc::UnboundedSender<Cmd>,
    /// Live event stream received from the daemon.
    pub events_rx: mpsc::UnboundedReceiver<Ev>,
}

/// Persistent bidirectional streaming client attached to a live [`super::DaemonHost`].
pub struct DaemonClient<Cmd, Focus, Ev> {
    status: DaemonStatus,
    reader: DaemonClientReader<Ev>,
    writer: DaemonClientWriter<Cmd, Focus>,
}

impl<Cmd, Focus, Ev> DaemonClient<Cmd, Focus, Ev>
where
    Cmd: Serialize,
    Focus: Serialize,
    Ev: DeserializeOwned,
{
    /// Returns the initial [`DaemonStatus`] captured during the `Subscribe` handshake.
    pub fn status(&self) -> &DaemonStatus {
        &self.status
    }

    /// Sends a command frame to the daemon.
    pub async fn send_command(&mut self, cmd: Cmd) -> Result<()> {
        self.writer.send_command(cmd).await
    }

    /// Sends a focus update frame to the daemon.
    pub async fn set_focus(&mut self, focus: Focus) -> Result<()> {
        self.writer.set_focus(focus).await
    }

    /// Sends a combined command/focus nudge frame to the daemon.
    pub async fn send_nudge(&mut self, cmd: Option<Cmd>, focus: Option<Focus>) -> Result<()> {
        self.writer.send_nudge(cmd, focus).await
    }

    /// Sends a keepalive ping frame to the daemon.
    pub async fn ping(&mut self) -> Result<()> {
        self.writer.ping().await
    }

    /// Reads the next raw [`DaemonResponse`] frame from the daemon.
    pub async fn recv_frame(&mut self) -> Result<Option<DaemonResponse<Ev>>> {
        self.reader.recv_frame().await
    }

    /// Reads the next [`DaemonResponse::Event`] payload from the daemon.
    pub async fn recv_event(&mut self) -> Result<Option<Ev>> {
        self.reader.recv_event().await
    }

    /// Splits this client into its initial status, reader half, and writer half for concurrent
    /// reading and writing.
    pub fn split(
        self,
    ) -> (
        DaemonStatus,
        DaemonClientReader<Ev>,
        DaemonClientWriter<Cmd, Focus>,
    ) {
        (self.status, self.reader, self.writer)
    }

    /// Spawns a background forwarding task bridging the IPC stream to Tokio `watch`/`mpsc`
    /// channels suitable for plugging directly into a TUI `SyncController`.
    ///
    /// Commands for which `should_forward_cmd(&cmd)` returns `false` (for example local
    /// `SyncCommand::Shutdown`) are silently dropped so a closing TUI client never terminates the
    /// shared background daemon.
    pub fn into_channels<F>(
        self,
        initial_focus: Focus,
        should_forward_cmd: F,
    ) -> TuiDaemonChannels<Cmd, Focus, Ev>
    where
        Cmd: Send + 'static,
        Focus: Clone + Send + Sync + 'static,
        Ev: Send + 'static,
        F: Fn(&Cmd) -> bool + Send + 'static,
    {
        let (status, mut reader, mut writer) = self.split();
        let (focus_tx, mut focus_rx) = watch::channel(initial_focus);
        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<Cmd>();
        let (events_tx, events_rx) = mpsc::unbounded_channel::<Ev>();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = events_tx.closed() => break,
                    changed = focus_rx.changed() => {
                        match changed {
                            Ok(()) => {
                                let focus = focus_rx.borrow_and_update().clone();
                                if writer.set_focus(focus).await.is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    maybe_cmd = cmd_rx.recv() => {
                        match maybe_cmd {
                            Some(cmd) => {
                                if !should_forward_cmd(&cmd) {
                                    continue;
                                }
                                if writer.send_command(cmd).await.is_err() {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                    frame = reader.recv_frame() => {
                        match frame {
                            Ok(Some(DaemonResponse::Event(ev))) => {
                                if events_tx.send(ev).is_err() {
                                    break;
                                }
                            }
                            Ok(Some(DaemonResponse::Pong | DaemonResponse::Ack { .. } | DaemonResponse::Status(_) | DaemonResponse::Subscribed(_))) => {}
                            Ok(Some(DaemonResponse::Error { .. }) | None) | Err(_) => break,
                        }
                    }
                }
            }
        });

        TuiDaemonChannels {
            status,
            focus_tx,
            cmd_tx,
            events_rx,
        }
    }
}

/// Attempts to attach a streaming TUI [`DaemonClient`] to a running daemon at `paths`.
///
/// Verifies optional version and scope compatibility, cleans up stale runtime/socket files if the
/// endpoint is definitively dead, performs the authenticated `Subscribe` handshake within
/// `options.timeout`, and returns `None` if no compatible daemon is reachable.
pub async fn try_connect_tui_at<Cmd, Focus, Ev>(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    options: &TuiConnectOptions<'_>,
) -> Option<DaemonClient<Cmd, Focus, Ev>>
where
    Cmd: Serialize,
    Focus: Serialize,
    Ev: DeserializeOwned,
{
    let info = read_json_or_clean::<DaemonRuntimeInfo>(&paths.state_file)?;
    if let Some(expected_version) = options.expected_version {
        if info.version != expected_version {
            return None;
        }
    }
    if !options
        .scope_policy
        .matches(options.expected_scope, info.scope.as_deref())
    {
        return None;
    }

    let stream =
        match connect_ipc(transport, &info.transport, &info.endpoint, options.timeout).await {
            Ok(s) => s,
            Err(err) => {
                if is_stale_connect_error(&err) {
                    cleanup_stale_files(paths, Some(&info.transport), Some(&info.endpoint));
                }
                return None;
            }
        };

    let (read_half, mut write_half) = tokio::io::split(stream);
    let subscribe_frame = AuthenticatedRequest::<Cmd, Focus> {
        secret: info.secret,
        request: DaemonRequest::Subscribe,
    };
    if write_json_line_with_timeout(&mut write_half, &subscribe_frame, options.timeout)
        .await
        .is_err()
    {
        return None;
    }

    let mut reader = BufReader::new(read_half);
    let initial_status = match tokio::time::timeout(
        options.timeout,
        read_limited_line_with_max(&mut reader, options.max_frame_bytes),
    )
    .await
    {
        Ok(Ok(Some(raw))) => match serde_json::from_str::<DaemonResponse<Ev>>(&raw) {
            Ok(DaemonResponse::Subscribed(status)) => status,
            _ => return None,
        },
        _ => return None,
    };

    Some(DaemonClient {
        status: initial_status,
        reader: DaemonClientReader {
            reader,
            max_frame_bytes: options.max_frame_bytes,
            _ev: PhantomData,
        },
        writer: DaemonClientWriter {
            writer: write_half,
            _types: PhantomData,
        },
    })
}
