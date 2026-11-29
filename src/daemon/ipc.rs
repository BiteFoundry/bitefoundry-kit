//! Cross-platform local IPC transport (Windows Named Pipe, Unix Domain Socket, loopback TCP)
//! and fast synchronous liveness probing.

use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::Pin,
    task::{Context as TaskContext, Poll},
    time::Duration,
};

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
};

use crate::util::{canonicalize_existing_ancestor, hex_encode};

/// Default timeout for short one-shot IPC roundtrips (status, nudge, shutdown).
pub const DEFAULT_IPC_CONNECT_TIMEOUT: Duration = Duration::from_millis(400);
/// Default timeout when attaching a TUI session to a running daemon.
pub const DEFAULT_TUI_CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
/// Default fast TCP loopback probe timeout (~25ms).
pub const DEFAULT_FAST_TCP_PROBE_TIMEOUT: Duration = Duration::from_millis(25);

/// Transport naming and preference configuration for a BiteFoundry daemon.
#[derive(Debug, Clone)]
pub struct IpcTransportConfig {
    /// Short application identifier used in Unix socket fallback directories and Windows named
    /// pipe prefixes (e.g. `"atlassian-cli"`, `"teams-cli"`, `"notion-cli"`).
    pub app_id: String,
    /// Socket filename inside the app config/data directory on Unix (e.g. `"daemon.sock"` or
    /// `"atlassian-daemon.sock"`).
    pub unix_socket_name: String,
    /// Prefer Windows Named Pipes over loopback TCP on Windows (default `true`).
    pub allow_windows_named_pipe: bool,
    /// Prefer Unix Domain Sockets over loopback TCP on Unix (default `true`).
    pub allow_unix_socket: bool,
}

impl IpcTransportConfig {
    /// Creates an [`IpcTransportConfig`] with Named Pipes and Unix Domain Sockets enabled.
    pub fn new(app_id: impl Into<String>, unix_socket_name: impl Into<String>) -> Self {
        Self {
            app_id: app_id.into(),
            unix_socket_name: unix_socket_name.into(),
            allow_windows_named_pipe: true,
            allow_unix_socket: true,
        }
    }

    /// Enables or disables Windows Named Pipe binding/connecting.
    pub fn with_windows_named_pipe(mut self, allow: bool) -> Self {
        self.allow_windows_named_pipe = allow;
        self
    }

    /// Enables or disables Unix Domain Socket binding/connecting.
    pub fn with_unix_socket(mut self, allow: bool) -> Self {
        self.allow_unix_socket = allow;
        self
    }

    /// Returns the expected Windows named pipe prefix `\\.\pipe\<app_id>-daemon-`.
    pub fn windows_pipe_prefix(&self) -> String {
        format!(r"\\.\pipe\{}-daemon-", self.app_id)
    }
}

/// Active IPC listener bound by [`bind_ipc_listener`] along with its advertised transport metadata.
pub struct BoundIpcListener {
    pub listener: IpcListener,
    pub transport: String,
    pub endpoint: String,
    pub unix_socket_path: Option<PathBuf>,
}

/// Cross-platform async local IPC listener.
pub enum IpcListener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(tokio::net::UnixListener),
    #[cfg(windows)]
    Pipe {
        name: String,
        server: tokio::net::windows::named_pipe::NamedPipeServer,
    },
}

impl IpcListener {
    /// Accepts the next inbound local IPC client connection.
    pub async fn accept(&mut self) -> io::Result<IpcStream> {
        match self {
            IpcListener::Tcp(listener) => {
                let (stream, _) = listener.accept().await?;
                let _ = stream.set_nodelay(true);
                Ok(IpcStream::Tcp(stream))
            }
            #[cfg(unix)]
            IpcListener::Unix(listener) => {
                let (stream, _) = listener.accept().await?;
                Ok(IpcStream::Unix(stream))
            }
            #[cfg(windows)]
            IpcListener::Pipe { name, server } => {
                server.connect().await?;
                let next_server =
                    tokio::net::windows::named_pipe::ServerOptions::new().create(name.as_str())?;
                let connected = std::mem::replace(server, next_server);
                Ok(IpcStream::PipeServer(connected))
            }
        }
    }
}

/// Cross-platform async local IPC byte stream implementing [`AsyncRead`] and [`AsyncWrite`].
pub enum IpcStream {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
    #[cfg(windows)]
    PipeServer(tokio::net::windows::named_pipe::NamedPipeServer),
    #[cfg(windows)]
    PipeClient(tokio::net::windows::named_pipe::NamedPipeClient),
}

impl AsyncRead for IpcStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match &mut *self {
            IpcStream::Tcp(s) => Pin::new(s).poll_read(cx, buf),
            #[cfg(unix)]
            IpcStream::Unix(s) => Pin::new(s).poll_read(cx, buf),
            #[cfg(windows)]
            IpcStream::PipeServer(s) => Pin::new(s).poll_read(cx, buf),
            #[cfg(windows)]
            IpcStream::PipeClient(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for IpcStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match &mut *self {
            IpcStream::Tcp(s) => Pin::new(s).poll_write(cx, buf),
            #[cfg(unix)]
            IpcStream::Unix(s) => Pin::new(s).poll_write(cx, buf),
            #[cfg(windows)]
            IpcStream::PipeServer(s) => Pin::new(s).poll_write(cx, buf),
            #[cfg(windows)]
            IpcStream::PipeClient(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            IpcStream::Tcp(s) => Pin::new(s).poll_flush(cx),
            #[cfg(unix)]
            IpcStream::Unix(s) => Pin::new(s).poll_flush(cx),
            #[cfg(windows)]
            IpcStream::PipeServer(s) => Pin::new(s).poll_flush(cx),
            #[cfg(windows)]
            IpcStream::PipeClient(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            IpcStream::Tcp(s) => Pin::new(s).poll_shutdown(cx),
            #[cfg(unix)]
            IpcStream::Unix(s) => Pin::new(s).poll_shutdown(cx),
            #[cfg(windows)]
            IpcStream::PipeServer(s) => Pin::new(s).poll_shutdown(cx),
            #[cfg(windows)]
            IpcStream::PipeClient(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// Computes a stable 12-character hex hash of `dir` after canonicalizing its existing ancestor.
pub fn dir_short_hash(dir: &Path) -> String {
    let canonical = canonicalize_existing_ancestor(dir);
    let mut hasher = Sha256::new();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        hasher.update(canonical.as_os_str().as_bytes());
    }
    #[cfg(not(unix))]
    {
        hasher.update(canonical.to_string_lossy().as_bytes());
    }
    let digest = hex_encode(hasher.finalize());
    digest[..12].to_string()
}

fn path_byte_len(path: &Path) -> usize {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().len()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().len()
    }
}

/// Computes the per-directory Windows Named Pipe endpoint name.
pub fn select_windows_pipe_name(config: &IpcTransportConfig, dir: &Path) -> String {
    let short_hash = dir_short_hash(dir);
    format!("{}{short_hash}", config.windows_pipe_prefix())
}

/// Computes the Unix Domain Socket path for `dir`, falling back to `XDG_RUNTIME_DIR` or `/tmp`
/// if `dir/<unix_socket_name>` exceeds the portable 90-byte `sun_path` threshold.
pub fn select_unix_socket_path(config: &IpcTransportConfig, dir: &Path) -> PathBuf {
    let xdg = std::env::var("XDG_RUNTIME_DIR").ok();
    select_unix_socket_path_with_xdg(config, dir, xdg.as_deref())
}

/// Testable variant of [`select_unix_socket_path`] accepting an explicit `XDG_RUNTIME_DIR`.
pub fn select_unix_socket_path_with_xdg(
    config: &IpcTransportConfig,
    dir: &Path,
    xdg_runtime_dir: Option<&str>,
) -> PathBuf {
    let candidate = dir.join(&config.unix_socket_name);
    if path_byte_len(&candidate) <= 90 {
        return candidate;
    }

    let short_hash = dir_short_hash(dir);
    if let Some(trimmed) = xdg_runtime_dir.map(str::trim).filter(|s| !s.is_empty()) {
        let xdg_candidate = PathBuf::from(trimmed)
            .join(&config.app_id)
            .join(format!("daemon-{short_hash}.sock"));
        if path_byte_len(&xdg_candidate) <= 90 {
            return xdg_candidate;
        }
    }

    PathBuf::from(format!(
        "/tmp/{}-{short_hash}/{}",
        config.app_id, config.unix_socket_name
    ))
}

#[cfg(unix)]
fn ensure_unix_socket_dir(sock_path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = sock_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create socket directory: {}", parent.display()))?;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).with_context(
            || {
                format!(
                    "Failed to set permissions on socket directory: {}",
                    parent.display()
                )
            },
        )?;
    }
    Ok(())
}

/// Binds the highest-priority local IPC listener permitted by `config` (Windows Named Pipe on
/// Windows, Unix Domain Socket with `0600` permissions on Unix, falling back to `127.0.0.1:0`).
#[cfg_attr(not(any(unix, windows)), allow(unused_variables))]
pub async fn bind_ipc_listener(
    config: &IpcTransportConfig,
    dir: &Path,
) -> Result<BoundIpcListener> {
    #[cfg(windows)]
    if config.allow_windows_named_pipe {
        let pipe_name = select_windows_pipe_name(config, dir);
        if let Ok(server) = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .create(&pipe_name)
        {
            return Ok(BoundIpcListener {
                listener: IpcListener::Pipe {
                    name: pipe_name.clone(),
                    server,
                },
                transport: "pipe".to_string(),
                endpoint: pipe_name,
                unix_socket_path: None,
            });
        }
    }

    #[cfg(unix)]
    if config.allow_unix_socket {
        use std::os::unix::fs::PermissionsExt;
        let sock_path = select_unix_socket_path(config, dir);
        if ensure_unix_socket_dir(&sock_path).is_ok() {
            if sock_path.exists() {
                if std::os::unix::net::UnixStream::connect(&sock_path).is_ok() {
                    bail!("Daemon socket is already active: {}", sock_path.display());
                }
                let _ = std::fs::remove_file(&sock_path);
            }
            if let Ok(listener) = tokio::net::UnixListener::bind(&sock_path) {
                let _ =
                    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));
                let endpoint = sock_path.to_string_lossy().into_owned();
                return Ok(BoundIpcListener {
                    listener: IpcListener::Unix(listener),
                    transport: "unix".to_string(),
                    endpoint,
                    unix_socket_path: Some(sock_path),
                });
            }
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .context("Failed to bind local IPC TCP listener")?;
    let endpoint = listener
        .local_addr()
        .context("Failed to get local IPC TCP address")?
        .to_string();
    Ok(BoundIpcListener {
        listener: IpcListener::Tcp(listener),
        transport: "tcp".to_string(),
        endpoint,
        unix_socket_path: None,
    })
}

/// Connects to an IPC endpoint advertised in a daemon state file. Refuses non-loopback TCP
/// addresses and mismatched Windows Named Pipe prefixes for security.
pub async fn connect_ipc(
    config: &IpcTransportConfig,
    transport: &str,
    endpoint: &str,
    timeout: Duration,
) -> Result<IpcStream> {
    match transport {
        #[cfg(windows)]
        "pipe" => {
            let prefix = config.windows_pipe_prefix();
            if !endpoint.starts_with(&prefix) {
                bail!("Invalid daemon pipe endpoint: {endpoint}");
            }
            let deadline = std::time::Instant::now() + timeout;
            loop {
                match tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
                    Ok(client) => return Ok(IpcStream::PipeClient(client)),
                    Err(err)
                        if err.raw_os_error() == Some(231)
                            && std::time::Instant::now() < deadline =>
                    {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(err) => {
                        return Err(err)
                            .with_context(|| format!("Named pipe connection failed: {endpoint}"));
                    }
                }
            }
        }
        #[cfg(unix)]
        "unix" => {
            let _ = config;
            let stream = tokio::time::timeout(timeout, tokio::net::UnixStream::connect(endpoint))
                .await
                .context("Unix socket connection timed out")?
                .context("Unix socket connection failed")?;
            Ok(IpcStream::Unix(stream))
        }
        "tcp" | "tcp-loopback" => {
            let _ = config;
            let addr: SocketAddr = endpoint
                .parse()
                .with_context(|| format!("Invalid TCP endpoint: {endpoint}"))?;
            if !addr.ip().is_loopback() {
                bail!("Refusing to connect to non-loopback IPC address for security: {endpoint}");
            }
            // Windows loopback TCP connect takes ~2s to surface WSAECONNREFUSED on a dead port.
            let connect_timeout = if cfg!(windows) {
                timeout.max(Duration::from_millis(2_500))
            } else {
                timeout
            };
            let stream = tokio::time::timeout(connect_timeout, TcpStream::connect(addr))
                .await
                .context("TCP IPC connection timed out")?
                .context("TCP IPC connection failed")?;
            let _ = stream.set_nodelay(true);
            Ok(IpcStream::Tcp(stream))
        }
        other => bail!("Unsupported IPC transport: {other}"),
    }
}

/// Returns `true` when an error chain indicates a dead/stale IPC endpoint rather than a transient
/// timeout.
pub fn is_stale_connect_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause.downcast_ref::<io::Error>().is_some_and(|io_err| {
            matches!(
                io_err.kind(),
                io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::NotFound
                    | io::ErrorKind::AddrNotAvailable
            )
        })
    })
}

/// Returns `true` when a fast TCP probe error proves nothing is listening on the port.
/// A timeout does NOT prove staleness because a busy daemon may simply exceed the 25 ms budget.
pub fn fast_probe_error_proves_stale(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::ConnectionRefused
}

/// Outcome of [`probe_endpoint_fast`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastProbeResult {
    /// A live listener accepted the probe (or reported pipe-busy `ERROR_PIPE_BUSY`).
    Alive,
    /// The endpoint is definitively dead or invalid and its state file should be cleaned up.
    Stale,
    /// The probe timed out or hit a non-conclusive error; keep the state file intact.
    BusyOrTransient,
}

/// Fast synchronous (<25ms) local liveness probe for a daemon endpoint.
pub fn probe_endpoint_fast(
    config: &IpcTransportConfig,
    transport: &str,
    endpoint: &str,
) -> FastProbeResult {
    match transport {
        #[cfg(windows)]
        "pipe" => {
            if !endpoint.starts_with(&config.windows_pipe_prefix()) {
                return FastProbeResult::Stale;
            }
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(endpoint)
            {
                Ok(_) => FastProbeResult::Alive,
                Err(err) if err.raw_os_error() == Some(231) => FastProbeResult::Alive,
                Err(_) => FastProbeResult::Stale,
            }
        }
        #[cfg(unix)]
        "unix" => {
            let _ = config;
            if !Path::new(endpoint).exists() {
                return FastProbeResult::Stale;
            }
            if std::os::unix::net::UnixStream::connect(endpoint).is_ok() {
                FastProbeResult::Alive
            } else {
                FastProbeResult::Stale
            }
        }
        "tcp" | "tcp-loopback" => {
            let _ = config;
            let Ok(addr) = endpoint.parse::<SocketAddr>() else {
                return FastProbeResult::Stale;
            };
            if !addr.ip().is_loopback() {
                return FastProbeResult::BusyOrTransient;
            }
            match std::net::TcpStream::connect_timeout(&addr, DEFAULT_FAST_TCP_PROBE_TIMEOUT) {
                Ok(_) => FastProbeResult::Alive,
                Err(err) if fast_probe_error_proves_stale(&err) => FastProbeResult::Stale,
                Err(_) => FastProbeResult::BusyOrTransient,
            }
        }
        _ => FastProbeResult::Stale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_socket_path_falls_back_when_directory_is_too_long() {
        let cfg = IpcTransportConfig::new("demo-cli", "demo-daemon.sock");
        let short = select_unix_socket_path_with_xdg(&cfg, Path::new("/tmp/a"), None);
        assert_eq!(short, PathBuf::from("/tmp/a").join("demo-daemon.sock"));

        let long_dir = PathBuf::from(format!("/{}", "a".repeat(100)));
        let xdg = select_unix_socket_path_with_xdg(&cfg, &long_dir, Some("/run/user/1000"));
        assert!(xdg.to_string_lossy().contains("demo-cli"));
        assert!(path_byte_len(&xdg) <= 90);

        let tmp = select_unix_socket_path_with_xdg(&cfg, &long_dir, None);
        assert!(tmp.to_string_lossy().starts_with("/tmp/demo-cli-"));
    }

    #[test]
    fn classifies_stale_connect_and_fast_probe_errors() {
        let err: anyhow::Error = io::Error::new(io::ErrorKind::ConnectionRefused, "refused").into();
        assert!(is_stale_connect_error(&err));
        let timeout_err: anyhow::Error = io::Error::new(io::ErrorKind::TimedOut, "timeout").into();
        assert!(!is_stale_connect_error(&timeout_err));
        assert!(fast_probe_error_proves_stale(&io::Error::new(
            io::ErrorKind::ConnectionRefused,
            "refused"
        )));
        assert!(!fast_probe_error_proves_stale(&io::Error::new(
            io::ErrorKind::TimedOut,
            "timeout"
        )));
    }
}
