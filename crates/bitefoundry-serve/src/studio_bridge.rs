//! Loopback bridge between a running Studio TUI and agents of the same OS user.
//!
//! [`StudioBridge`] serves exactly two authenticated routes from its own thread and registers itself
//! in a private per-user directory:
//! - `GET /api/selection` returns the shared [`SelectionSnapshot`].
//! - `POST /api/goto` hands a [`GotoRequest`] to the TUI and waits for its answer.
//!
//! [`fetch_selection`] and [`post_goto`] find the Studio that has a file open and call it. They
//! block, so call them outside async tasks.

use std::{
    ffi::OsString,
    fs, io,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, RwLock, TryLockError,
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use bitefoundry_runtime::{
    secret_file::{cleanup_owned_state_file, dir_short_hash, write_secret_file_atomic},
    util::canonicalize_existing_ancestor,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::{
    config::{generate_session_token, ServeOptions},
    error::{require_json_content_type, ApiError, ErrorEnvelope},
    server::{bind_and_serve, ServeError},
};

/// How long the TUI may take to answer a [`GotoRequest`].
const GOTO_TIMEOUT: Duration = Duration::from_secs(5);
/// How long open connections may finish after shutdown starts.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(100);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
/// Longer than [`GOTO_TIMEOUT`], so the Studio's own answer arrives first.
const CLIENT_IO_TIMEOUT: Duration = Duration::from_secs(8);
/// How often `GET /api/selection` retries while the TUI is updating the snapshot.
const SELECTION_RETRY: Duration = Duration::from_millis(5);

/// What the Studio currently shows, as returned by `GET /api/selection`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SelectionSnapshot {
    pub app: String,
    pub file: String,
    /// Unsaved edits exist, so `selection` refers to the screen and not to the file on disk.
    pub dirty: bool,
    /// App-specific selection, for example `{"kind": "none"}`.
    pub selection: Value,
}

/// Snapshot shared between the TUI, which updates it, and the bridge, which serves it.
pub type SharedSelection = Arc<RwLock<SelectionSnapshot>>;

/// A `POST /api/goto` waiting for the TUI. Dropping it unanswered rejects the request.
///
/// It can expire while queued, so check [`is_active`](Self::is_active) right before navigating.
#[derive(Debug)]
pub struct GotoRequest {
    /// JSON body as sent by the client.
    pub payload: Value,
    reply: oneshot::Sender<Result<Value, ApiError>>,
    closing: Arc<AtomicBool>,
}

impl GotoRequest {
    /// Whether the client still waits for this request. `false` once it timed out or disconnected,
    /// or its bridge was rotated or dropped; discard the request then instead of navigating.
    pub fn is_active(&self) -> bool {
        !self.closing.load(Ordering::SeqCst) && !self.reply.is_closed()
    }

    /// Answers `200 OK` with `body`; call only once the cursor or view has actually moved. Does
    /// nothing if the request is no longer [active](Self::is_active).
    pub fn accept(self, body: Value) {
        self.answer(Ok(body));
    }

    /// Declines with one machine-readable reason, which becomes the JSON error `code`: `404` for
    /// `not_found`, `400` for `invalid_target`, and `409` for state such as `dirty`,
    /// `active_interaction` or `editing_story`. Does nothing if the request is no longer
    /// [active](Self::is_active).
    pub fn reject(self, reason: &str) {
        self.answer(Err(goto_error(reason)));
    }

    fn answer(self, result: Result<Value, ApiError>) {
        if self.is_active() {
            let _ = self.reply.send(result);
        }
    }
}

fn goto_error(reason: &str) -> ApiError {
    let status = match reason {
        "not_found" => StatusCode::NOT_FOUND,
        "invalid_target" => StatusCode::BAD_REQUEST,
        _ => StatusCode::CONFLICT,
    };
    ApiError::new(status, reason, format!("Studio declined goto: {reason}"))
}

type GotoHandler = Arc<dyn Fn(GotoRequest) + Send + Sync>;

/// Why a bridge could not start. The Studio itself can keep running without one.
#[derive(Debug, thiserror::Error)]
pub enum StudioBridgeError {
    #[error("cannot create private Studio registration: {0}")]
    Registration(String),
    #[error(transparent)]
    Serve(#[from] ServeError),
    #[error("cannot run Studio bridge thread: {0}")]
    Thread(#[from] io::Error),
}

/// Contents of a discovery file. Has no `Debug`, so the token cannot be logged by accident.
#[derive(Serialize, Deserialize)]
struct Registration {
    pid: u32,
    instance_id: String,
    port: u16,
    token: String,
    file_path: String,
}

/// A running bridge for one open file. Dropping it removes its own registration and stops the
/// server; do that when the Studio switches to a document that has no file yet.
pub struct StudioBridge {
    app: String,
    on_goto: GotoHandler,
    registry: PathBuf,
    registration: PathBuf,
    instance_id: String,
    /// Set first on drop: queued requests expire and handlers stop waiting for the TUI.
    closing: Arc<AtomicBool>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl StudioBridge {
    /// Starts the server on an ephemeral `127.0.0.1` port with a new Bearer token and registers it
    /// for `file_path`.
    ///
    /// `on_goto` runs on the server thread and must not block: forward the request into the TUI's
    /// event channel and answer it there with [`GotoRequest::accept`] or [`GotoRequest::reject`],
    /// or discard it if it is no longer [active](GotoRequest::is_active).
    pub fn start(
        app: &str,
        file_path: &Path,
        selection: SharedSelection,
        on_goto: impl Fn(GotoRequest) + Send + Sync + 'static,
    ) -> Result<Self, StudioBridgeError> {
        Self::start_in(registry_dir(), app, file_path, selection, Arc::new(on_goto))
    }

    /// Moves to another file after Open or Save As. The old server, token and registration are gone
    /// before the new ones exist. Pass a new `selection`, so the old token never reads the new file.
    pub fn rotate(
        self,
        file_path: &Path,
        selection: SharedSelection,
    ) -> Result<Self, StudioBridgeError> {
        let (registry, app, on_goto) = (
            self.registry.clone(),
            self.app.clone(),
            self.on_goto.clone(),
        );
        drop(self);
        Self::start_in(registry, &app, file_path, selection, on_goto)
    }

    /// Makes this Studio the preferred one when several have the same file open. Call it when the
    /// Studio gains focus.
    pub fn mark_active(&self) {
        let _ = fs::File::options()
            .write(true)
            .open(&self.registration)
            .and_then(|file| file.set_modified(SystemTime::now()));
    }

    fn start_in(
        registry: PathBuf,
        app: &str,
        file_path: &Path,
        selection: SharedSelection,
        on_goto: GotoHandler,
    ) -> Result<Self, StudioBridgeError> {
        secure_private_dir(&registry).map_err(|err| {
            StudioBridgeError::Registration(format!("{}: {err}", registry.display()))
        })?;

        let closing = Arc::new(AtomicBool::new(false));
        let router = Router::new()
            .route(
                "/api/selection",
                get(get_selection).with_state((selection, closing.clone())),
            )
            .route(
                "/api/goto",
                post(post_goto_route).with_state((on_goto.clone(), closing.clone())),
            );
        let (stop, stopped) = oneshot::channel();
        let (ready, started) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("studio-bridge".to_string())
            .spawn(move || run_server(router, stopped, &ready))?;

        let mut instance_id = generate_session_token();
        instance_id.truncate(16);
        let (prefix, file_path) = registration_key(app, file_path);
        let bridge = Self {
            app: app.to_string(),
            on_goto,
            registration: registry.join(format!("{prefix}{instance_id}.json")),
            registry,
            instance_id: instance_id.clone(),
            closing,
            stop: Some(stop),
            thread: Some(thread),
        };
        let (port, token) = started
            .recv()
            .map_err(|_| io::Error::other("server thread ended before it was ready"))??;

        let json = serde_json::to_vec(&Registration {
            pid: std::process::id(),
            instance_id,
            port,
            token,
            file_path,
        })
        .map_err(io::Error::from)?;
        write_secret_file_atomic(&bridge.registration, &json)
            .map_err(|err| StudioBridgeError::Registration(format!("{err:#}")))?;
        Ok(bridge)
    }
}

impl Drop for StudioBridge {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::SeqCst);
        cleanup_owned_state_file::<Registration, _>(&self.registration, &self.instance_id, |r| {
            &r.instance_id
        });
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

type Started = Result<(u16, String), StudioBridgeError>;

fn run_server(router: Router, stopped: oneshot::Receiver<()>, ready: &mpsc::Sender<Started>) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            let _ = ready.send(Err(err.into()));
            return;
        }
    };
    runtime.block_on(async {
        let server = match bind_and_serve(router, &ServeOptions::loopback(0)).await {
            Ok(server) => server,
            Err(err) => {
                let _ = ready.send(Err(err.into()));
                return;
            }
        };
        let token = server.auth().token().unwrap_or_default().to_string();
        let _ = ready.send(Ok((server.local_addr().port(), token)));

        let (closing, closed) = oneshot::channel();
        let serve = server.serve_with_shutdown(async move {
            let _ = stopped.await;
            let _ = closing.send(());
        });
        // Graceful shutdown alone would wait for a stalled client, or for a goto that the TUI
        // thread now dropping the bridge can no longer answer.
        let deadline = async {
            let _ = closed.await;
            tokio::time::sleep(SHUTDOWN_GRACE).await;
        };
        tokio::select! {
            _ = serve => {}
            () = deadline => {}
        }
    });
}

/// Never blocks on the lock: the TUI may hold it while it waits for this thread to shut down.
async fn get_selection(
    State((selection, closing)): State<(SharedSelection, Arc<AtomicBool>)>,
) -> Result<Json<SelectionSnapshot>, ApiError> {
    loop {
        match selection.try_read() {
            Ok(snapshot) => return Ok(Json(snapshot.clone())),
            Err(TryLockError::Poisoned(err)) => return Ok(Json(err.into_inner().clone())),
            Err(TryLockError::WouldBlock) => {}
        }
        if closing.load(Ordering::SeqCst) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "studio_closing",
                "Studio is closing this file",
            ));
        }
        tokio::time::sleep(SELECTION_RETRY).await;
    }
}

async fn post_goto_route(
    State((on_goto, closing)): State<(GotoHandler, Arc<AtomicBool>)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    require_json_content_type(&headers)?;
    let payload = serde_json::from_slice(&body)
        .map_err(|err| ApiError::bad_request(format!("invalid JSON body: {err}")))?;
    let (reply, answer) = oneshot::channel();
    on_goto(GotoRequest {
        payload,
        reply,
        closing,
    });
    match tokio::time::timeout(GOTO_TIMEOUT, answer).await {
        Ok(Ok(result)) => result.map(Json),
        Ok(Err(_)) => Err(goto_error("studio_closing")),
        Err(_) => Err(goto_error("studio_busy")),
    }
}

/// `$XDG_RUNTIME_DIR/bitefoundry`, or a per-user directory below the temp directory without it.
fn registry_dir() -> PathBuf {
    registry_dir_from(std::env::var_os("XDG_RUNTIME_DIR"), &std::env::temp_dir())
}

fn registry_dir_from(xdg_runtime_dir: Option<OsString>, temp: &Path) -> PathBuf {
    if let Some(xdg) = xdg_runtime_dir.filter(|dir| !dir.is_empty()) {
        return Path::new(&xdg).join("bitefoundry");
    }
    #[cfg(unix)]
    let name = format!("bitefoundry-studio-{}", rustix::process::geteuid().as_raw());
    #[cfg(not(unix))]
    let name = "bitefoundry-studio";
    temp.join(name)
}

/// Creates `dir` for the current user only, or tightens it to `0700` if this user owns it.
#[cfg(unix)]
fn secure_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
        _ => {}
    }
    if owned_dir_mode(dir)? != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    check_private_dir(dir)
}

#[cfg(not(unix))]
fn secure_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

/// Fails unless `dir` is a real directory that only the current user can use. Clients check this
/// too: another user could otherwise plant registrations in the shared temp directory.
#[cfg(unix)]
fn check_private_dir(dir: &Path) -> io::Result<()> {
    if owned_dir_mode(dir)? & 0o077 == 0 {
        Ok(())
    } else {
        Err(io::Error::other("directory is accessible to other users"))
    }
}

#[cfg(not(unix))]
fn check_private_dir(dir: &Path) -> io::Result<()> {
    fs::metadata(dir).map(|_| ())
}

#[cfg(unix)]
fn owned_dir_mode(dir: &Path) -> io::Result<u32> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(dir)?;
    if meta.is_dir() && meta.uid() == rustix::process::geteuid().as_raw() {
        Ok(meta.mode() & 0o777)
    } else {
        Err(io::Error::other(
            "not a directory owned by the current user",
        ))
    }
}

/// File name prefix and stored path that identify `file_path` for `app`.
fn registration_key(app: &str, file_path: &Path) -> (String, String) {
    let canonical = canonicalize_existing_ancestor(file_path);
    (
        format!("{app}-studio-{}-", dir_short_hash(&canonical)),
        canonical.to_string_lossy().into_owned(),
    )
}

/// Errors of [`fetch_selection`] and [`post_goto`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StudioClientError {
    #[error("no_active_studio: {path} is not open in a {app} Studio with the bridge enabled")]
    NoActiveStudio { app: String, path: String },
    /// The Studio answered with an error; `code` is its reason, for example `dirty`.
    #[error("{code}: {message}")]
    Rejected {
        status: u16,
        code: String,
        message: String,
    },
    /// A Studio is running but its answer could not be read or understood.
    #[error("studio_response_error: {reason}")]
    Response { reason: String },
    #[error("cannot read Studio registrations in {dir}: {reason}")]
    Registry { dir: String, reason: String },
}

/// Reads the current selection of the `app` Studio that has `path` open.
pub fn fetch_selection(app: &str, path: &Path) -> Result<SelectionSnapshot, StudioClientError> {
    call_studio(&registry_dir(), app, path, "GET", "/api/selection", "")
}

/// Asks the `app` Studio that has `path` open to navigate to the target in `payload`.
pub fn post_goto(app: &str, path: &Path, payload: &Value) -> Result<Value, StudioClientError> {
    let body = payload.to_string();
    call_studio(&registry_dir(), app, path, "POST", "/api/goto", &body)
}

/// Tries matching registrations, most recently active first. One whose Studio is gone is skipped:
/// its port refuses, closes without an answer, or belongs to a process that does not speak HTTP or
/// know the token. Any other failure comes from a running Studio and is returned.
fn call_studio<T: DeserializeOwned>(
    registry: &Path,
    app: &str,
    path: &Path,
    method: &str,
    route: &str,
    body: &str,
) -> Result<T, StudioClientError> {
    let (prefix, file_path) = registration_key(app, path);
    let registrations = find_registrations(registry, &prefix, &file_path).map_err(|err| {
        StudioClientError::Registry {
            dir: registry.display().to_string(),
            reason: err.to_string(),
        }
    })?;
    for registration in registrations {
        let raw = match send_request(&registration, method, route, body) {
            Ok(raw) if raw.starts_with(b"HTTP/1.") => raw,
            Ok(_) => continue,
            Err(err) if is_disconnect(&err) => continue,
            Err(err) => return Err(response_error(format!("no answer: {err}"))),
        };
        let Some((status, response)) = parse_response(&raw) else {
            return Err(response_error("incomplete or malformed HTTP response"));
        };
        if status == 401 {
            continue;
        }
        if status == 200 {
            return serde_json::from_slice(&response)
                .map_err(|err| response_error(format!("unexpected JSON: {err}")));
        }
        return Err(match serde_json::from_slice::<ErrorEnvelope>(&response) {
            Ok(envelope) => StudioClientError::Rejected {
                status,
                code: envelope.error.code,
                message: envelope.error.message,
            },
            Err(_) => response_error(format!("HTTP status {status}")),
        });
    }
    Err(StudioClientError::NoActiveStudio {
        app: app.to_string(),
        path: file_path,
    })
}

fn response_error(reason: impl Into<String>) -> StudioClientError {
    StudioClientError::Response {
        reason: reason.into(),
    }
}

fn is_disconnect(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
    )
}

fn find_registrations(
    registry: &Path,
    prefix: &str,
    file_path: &str,
) -> io::Result<Vec<Registration>> {
    match check_private_dir(registry) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    }
    let mut found = Vec::new();
    for entry in fs::read_dir(registry)?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(prefix) || !name.ends_with(".json") {
            continue;
        }
        let modified = entry.metadata().and_then(|meta| meta.modified()).ok();
        let registration = fs::read(entry.path())
            .ok()
            .and_then(|raw| serde_json::from_slice::<Registration>(&raw).ok())
            .filter(|registration| registration.file_path == file_path);
        if let Some(registration) = registration {
            found.push((modified, registration));
        }
    }
    found.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    Ok(found
        .into_iter()
        .map(|(_, registration)| registration)
        .collect())
}

fn send_request(
    registration: &Registration,
    method: &str,
    route: &str,
    body: &str,
) -> io::Result<Vec<u8>> {
    let port = registration.port;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    stream.set_read_timeout(Some(CLIENT_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_IO_TIMEOUT))?;
    let request = format!(
        "{method} {route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        registration.token,
        body.len(),
    );
    stream.write_all(request.as_bytes())?;
    let mut raw = Vec::new();
    match stream.read_to_end(&mut raw) {
        // An answer that broke off is not the same as no answer; `parse_response` judges it.
        Err(err) if raw.is_empty() => Err(err),
        _ => Ok(raw),
    }
}

/// Splits a complete HTTP/1.x response into its status and decoded body.
fn parse_response(raw: &[u8]) -> Option<(u16, Vec<u8>)> {
    let head_len = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&raw[..head_len]).ok()?;
    let body = &raw[head_len + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next()?.strip_prefix("HTTP/1.")?;
    let status = status_line.split(' ').nth(1)?.parse().ok()?;

    let mut content_length = None;
    for (name, value) in lines.filter_map(|line| line.split_once(':')) {
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked") {
            return Some((status, decode_chunked(body)?));
        }
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(value.parse::<usize>().ok()?);
        }
    }
    let body = match content_length {
        Some(len) => body.get(..len)?,
        None => body,
    };
    Some((status, body.to_vec()))
}

fn decode_chunked(mut rest: &[u8]) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_len = rest.windows(2).position(|w| w == b"\r\n")?;
        let line = std::str::from_utf8(&rest[..line_len]).ok()?;
        let size = usize::from_str_radix(line.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[line_len + 2..];
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(rest.get(..size)?);
        rest = rest[size..].strip_prefix(b"\r\n")?;
    }
}

/// Shortens `selection.text_preview` until the compact JSON of `response` fits `max_chars`, so MCP
/// output limits never cut coordinates. If even an empty preview is too long, the key is removed.
/// Other fields stay as they are, even if they exceed the limit on their own.
pub fn trim_text_preview(response: &mut Value, max_chars: usize) {
    let mut excess = response
        .to_string()
        .chars()
        .count()
        .saturating_sub(max_chars);
    let Some(Value::String(preview)) = response.pointer_mut("/selection/text_preview") else {
        return;
    };
    if excess == 0 {
        return;
    }
    excess += 1; // for the ellipsis
    while excess > 0 {
        let Some(removed) = preview.pop() else {
            // An excess of 1 is only the ellipsis: the empty preview itself fits.
            if excess > 1 {
                if let Some(Value::Object(selection)) = response.get_mut("selection") {
                    selection.remove("text_preview");
                }
            }
            return;
        };
        excess = excess.saturating_sub(match removed {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            '\0'..='\u{1f}' => 6,
            _ => 1,
        });
    }
    preview.push('…');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn start(registry: &Path, file: &Path) -> Result<StudioBridge, StudioBridgeError> {
        StudioBridge::start_in(
            registry.to_path_buf(),
            "docx",
            file,
            SharedSelection::default(),
            Arc::new(|request: GotoRequest| request.accept(json!({ "ok": true }))),
        )
    }

    fn select(registry: &Path, file: &Path) -> Result<SelectionSnapshot, StudioClientError> {
        call_studio(registry, "docx", file, "GET", "/api/selection", "")
    }

    #[test]
    fn registry_dir_prefers_xdg_and_falls_back_to_a_per_user_name() {
        let temp = Path::new("/tmp-root");
        assert_eq!(
            registry_dir_from(Some("/run/user/7".into()), temp),
            Path::new("/run/user/7").join("bitefoundry")
        );
        let fallback = registry_dir_from(None, temp);
        assert_eq!(fallback, registry_dir_from(Some("".into()), temp));
        assert_eq!(fallback.parent(), Some(temp));
        #[cfg(unix)]
        assert!(fallback
            .to_string_lossy()
            .ends_with(&format!("-{}", rustix::process::geteuid().as_raw())));
    }

    #[cfg(unix)]
    #[test]
    fn registry_is_0700_with_0600_files_and_tightens_a_loose_directory() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let temp = tempfile::tempdir().unwrap();
        let registry = registry_dir_from(None, temp.path());

        let bridge = start(&registry, &temp.path().join("a.docx")).unwrap();
        assert_eq!(mode(&registry), 0o700);
        assert_eq!(mode(&bridge.registration), 0o600);
        drop(bridge);

        fs::set_permissions(&registry, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(matches!(
            select(&registry, &temp.path().join("a.docx")),
            Err(StudioClientError::Registry { .. })
        ));
        let _bridge = start(&registry, &temp.path().join("a.docx")).unwrap();
        assert_eq!(mode(&registry), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn registry_owned_by_another_user_or_reached_by_symlink_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("a.docx");
        let link = temp.path().join("link");
        std::os::unix::fs::symlink(temp.path(), &link).unwrap();
        assert!(matches!(
            start(&link, &file),
            Err(StudioBridgeError::Registration(_))
        ));
        if !rustix::process::geteuid().is_root() {
            assert!(matches!(
                start(Path::new("/usr"), &file),
                Err(StudioBridgeError::Registration(_))
            ));
        }
    }

    #[test]
    fn stale_registrations_are_skipped_but_not_deleted() {
        let temp = tempfile::tempdir().unwrap();
        let registry = temp.path().join("registry");
        let file = temp.path().join("a.docx");
        let bridge = start(&registry, &file).unwrap();
        let live: Registration =
            serde_json::from_slice(&fs::read(&bridge.registration).unwrap()).unwrap();

        let unused_port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|listener| listener.local_addr())
            .unwrap()
            .port();
        let (prefix, file_path) = registration_key("docx", &file);
        // A dead port, and a port since reused by a Studio that has a different token.
        let stale: Vec<PathBuf> = [("dead", unused_port), ("reused", live.port)]
            .into_iter()
            .map(|(id, port)| {
                let path = registry.join(format!("{prefix}{id}.json"));
                let json = serde_json::to_vec(&Registration {
                    pid: 1,
                    instance_id: id.to_string(),
                    port,
                    token: "old".to_string(),
                    file_path: file_path.clone(),
                })
                .unwrap();
                write_secret_file_atomic(&path, &json).unwrap();
                path
            })
            .collect();

        assert_eq!(select(&registry, &file), Ok(SelectionSnapshot::default()));
        drop(bridge);
        assert!(matches!(
            select(&registry, &file),
            Err(StudioClientError::NoActiveStudio { .. })
        ));
        assert!(stale.iter().all(|path| path.exists()));
    }

    #[test]
    fn parses_content_length_and_chunked_bodies() {
        let sized = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}extra";
        assert_eq!(parse_response(sized), Some((200, b"{}".to_vec())));
        let chunked = b"HTTP/1.1 409 Conflict\r\nTransfer-Encoding: chunked\r\n\r\n\
                        3;x=y\r\n{\"a\r\nA\r\n\":\"01234\"}\r\n0\r\n\r\n";
        assert_eq!(
            parse_response(chunked),
            Some((409, b"{\"a\":\"01234\"}".to_vec()))
        );
        for truncated in [
            &b"HTTP/1.1 200 OK\r\ncontent-length: 9\r\n\r\n{}"[..],
            b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\nffffffffffffffff\r\n{}",
            b"SSH-2.0-OpenSSH\r\n\r\n",
            b"",
        ] {
            assert_eq!(parse_response(truncated), None);
        }
    }

    #[test]
    fn preview_is_trimmed_to_the_exact_limit_before_coordinates() {
        let full = json!({
            "app": "xlsx",
            "selection": { "active": "'Q1 \"x\"'!B2", "text_preview": "가\n\"\u{1}나".repeat(50) }
        });
        let len = |value: &Value| value.to_string().chars().count();
        let mut untouched = full.clone();
        trim_text_preview(&mut untouched, len(&full));
        assert_eq!(untouched, full);

        for limit in [len(&full) - 1, 200, 100] {
            let mut trimmed = full.clone();
            trim_text_preview(&mut trimmed, limit);
            assert!(len(&trimmed) <= limit, "{limit}");
            assert!(len(&trimmed) + 6 > limit, "{limit}");
            assert_eq!(trimmed["selection"]["active"], full["selection"]["active"]);
        }

        let mut impossible = full.clone();
        trim_text_preview(&mut impossible, 10);
        assert_eq!(
            impossible["selection"],
            json!({ "active": full["selection"]["active"] })
        );
    }

    #[test]
    fn preview_key_is_dropped_when_only_the_coordinates_fit() {
        let len = |value: &Value| value.to_string().chars().count();
        let mut coordinates = json!({ "app": "xlsx", "selection": { "active": "" } });
        let padding = "A".repeat(139 - len(&coordinates));
        coordinates["selection"]["active"] = json!(padding);
        assert_eq!(len(&coordinates), 139);
        let mut full = coordinates.clone();
        full["selection"]["text_preview"] = json!("some text");

        for limit in [139, 151, 156] {
            let mut trimmed = full.clone();
            trim_text_preview(&mut trimmed, limit);
            assert_eq!(trimmed, coordinates, "{limit}");
        }
        for (limit, preview) in [(157, ""), (158, "…"), (159, "s…")] {
            let mut trimmed = full.clone();
            trim_text_preview(&mut trimmed, limit);
            assert_eq!(trimmed["selection"]["text_preview"], preview, "{limit}");
            assert_eq!(len(&trimmed), limit);
        }
    }

    #[test]
    fn a_broken_answer_from_a_running_server_is_not_no_active_studio() {
        let temp = tempfile::tempdir().unwrap();
        let registry = temp.path().join("registry");
        let file = temp.path().join("a.docx");
        secure_private_dir(&registry).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (prefix, file_path) = registration_key("docx", &file);
        let json = serde_json::to_vec(&Registration {
            pid: 1,
            instance_id: "fake".to_string(),
            port: listener.local_addr().unwrap().port(),
            token: "t".to_string(),
            file_path,
        })
        .unwrap();
        write_secret_file_atomic(&registry.join(format!("{prefix}fake.json")), &json).unwrap();

        for (answer, expected) in [
            (
                "HTTP/1.1 200 OK\r\ncontent-length: 9\r\n\r\n{}",
                "studio_response_error",
            ),
            (
                "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n[]",
                "studio_response_error",
            ),
            (
                "HTTP/1.1 413 Too Large\r\n\r\ntoo large",
                "studio_response_error",
            ),
            ("SSH-2.0-OpenSSH\r\n", "no_active_studio"),
            ("", "no_active_studio"),
        ] {
            let error = thread::scope(|scope| {
                let client = scope.spawn(|| select(&registry, &file).unwrap_err());
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                stream.write_all(answer.as_bytes()).unwrap();
                drop(stream);
                client.join().unwrap().to_string()
            });
            assert!(error.starts_with(expected), "{answer:?}: {error}");
        }
    }
}
