//! Per-connection IPC request dispatcher and streaming TUI subscriber loop for [`super::host::DaemonHost`].

use std::{
    io,
    marker::PhantomData,
    sync::{atomic::Ordering, Arc},
};

use anyhow::Result;
use serde::{de::DeserializeOwned, Serialize};
use tokio::{
    io::{BufReader, WriteHalf},
    sync::{broadcast, watch},
};

use crate::util::constant_time_eq;

use super::{
    framing::{
        read_limited_line_with_max, serialize_json_line, write_raw_line_with_timeout,
        DEFAULT_IPC_WRITE_TIMEOUT,
    },
    host::{DaemonBackend, SharedHostState, DEFAULT_HANDSHAKE_TIMEOUT},
    ipc::IpcStream,
    process::AttachedClientGuard,
    protocol::{AuthenticatedRequest, DaemonRequest, DaemonResponse},
};

pub(super) struct ConnectionContext<Ev, B> {
    pub shared: Arc<SharedHostState>,
    pub backend: Arc<B>,
    pub broadcast_tx: broadcast::Sender<Ev>,
    pub shutdown_tx: watch::Sender<bool>,
    pub shutdown_rx: watch::Receiver<bool>,
    pub max_frame_bytes: usize,
}

struct SubscriberGuard<Cmd, Focus, Ev, B>
where
    Cmd: Send + 'static,
    Focus: Send + 'static,
    Ev: Clone + Send + 'static,
    B: DaemonBackend<Cmd, Focus, Ev>,
{
    client_id: u64,
    shared: Arc<SharedHostState>,
    backend: Arc<B>,
    _inner: Option<AttachedClientGuard<fn()>>,
    _types: PhantomData<fn(Cmd, Focus, Ev)>,
}

impl<Cmd, Focus, Ev, B> SubscriberGuard<Cmd, Focus, Ev, B>
where
    Cmd: Send + 'static,
    Focus: Send + 'static,
    Ev: Clone + Send + 'static,
    B: DaemonBackend<Cmd, Focus, Ev>,
{
    fn acquire(shared: &Arc<SharedHostState>, backend: Arc<B>) -> Self {
        let client_id = shared.next_client_id.fetch_add(1, Ordering::Relaxed);
        let inner = AttachedClientGuard::acquire(&shared.attached_clients);
        Self {
            client_id,
            shared: Arc::clone(shared),
            backend,
            _inner: Some(inner),
            _types: PhantomData,
        }
    }
}

impl<Cmd, Focus, Ev, B> Drop for SubscriberGuard<Cmd, Focus, Ev, B>
where
    Cmd: Send + 'static,
    Focus: Send + 'static,
    Ev: Clone + Send + 'static,
    B: DaemonBackend<Cmd, Focus, Ev>,
{
    fn drop(&mut self) {
        // Drop the RAII counter guard first so `attached_clients` is already decremented when
        // `on_client_detached` observes it.
        self._inner.take();
        self.shared.touch();
        let remaining = self.shared.attached_clients.load(Ordering::SeqCst);
        self.backend.on_client_detached(self.client_id, remaining);
    }
}

async fn write_frame_bytes(writer: &mut WriteHalf<IpcStream>, bytes: Vec<u8>) -> Result<()> {
    write_raw_line_with_timeout(writer, bytes, DEFAULT_IPC_WRITE_TIMEOUT).await
}

fn encode_response<Ev: Serialize>(resp: &DaemonResponse<Ev>) -> Result<Vec<u8>> {
    serialize_json_line(resp)
}

/// Tells a subscriber its command failed with `Ack { ok: false }`; returns `false` once the
/// subscriber can no longer be written to.
async fn write_command_failure<Ev: Serialize>(
    write_half: &mut WriteHalf<IpcStream>,
    error: String,
) -> bool {
    let reply = DaemonResponse::<Ev>::Ack {
        ok: false,
        error: Some(error),
    };
    match encode_response(&reply) {
        Ok(bytes) => write_frame_bytes(write_half, bytes).await.is_ok(),
        Err(_) => false,
    }
}

pub(super) async fn handle_client_connection<Cmd, Focus, Ev, B>(
    stream: IpcStream,
    mut ctx: ConnectionContext<Ev, B>,
) -> Result<()>
where
    Cmd: DeserializeOwned + Send + 'static,
    Focus: DeserializeOwned + Send + 'static,
    Ev: Clone + Serialize + Send + 'static,
    B: DaemonBackend<Cmd, Focus, Ev>,
{
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);

    let first_line = match tokio::time::timeout(
        DEFAULT_HANDSHAKE_TIMEOUT,
        read_limited_line_with_max(&mut reader, ctx.max_frame_bytes),
    )
    .await
    {
        Ok(Ok(Some(line))) => line,
        Ok(Ok(None)) => return Ok(()),
        Ok(Err(err)) if err.kind() == io::ErrorKind::InvalidData => {
            if let Ok(bytes) = encode_response(&DaemonResponse::<Ev>::Error {
                message: "frame_too_large".into(),
            }) {
                let _ = write_frame_bytes(&mut write_half, bytes).await;
            }
            return Ok(());
        }
        Ok(Err(_)) | Err(_) => return Ok(()),
    };

    let Ok(frame) = serde_json::from_str::<AuthenticatedRequest<Cmd, Focus>>(&first_line) else {
        if let Ok(bytes) = encode_response(&DaemonResponse::<Ev>::Error {
            message: "invalid_frame".into(),
        }) {
            let _ = write_frame_bytes(&mut write_half, bytes).await;
        }
        return Ok(());
    };

    if !constant_time_eq(frame.secret.as_bytes(), ctx.shared.secret.as_bytes()) {
        if let Ok(bytes) = encode_response(&DaemonResponse::<Ev>::Error {
            message: "unauthorized".into(),
        }) {
            let _ = write_frame_bytes(&mut write_half, bytes).await;
        }
        return Ok(());
    }

    match frame.request {
        DaemonRequest::Ping => {
            let bytes = encode_response(&DaemonResponse::<Ev>::Pong)?;
            write_frame_bytes(&mut write_half, bytes).await?;
        }
        DaemonRequest::Status => {
            let mut status = ctx.shared.snapshot_status();
            ctx.backend.populate_status_extra(&mut status);
            let bytes = encode_response(&DaemonResponse::<Ev>::Status(status))?;
            write_frame_bytes(&mut write_half, bytes).await?;
        }
        DaemonRequest::Command { cmd } => {
            let reply = match ctx.backend.on_command(cmd) {
                Ok(()) => DaemonResponse::<Ev>::Ack {
                    ok: true,
                    error: None,
                },
                Err(err) => DaemonResponse::<Ev>::Ack {
                    ok: false,
                    error: Some(err),
                },
            };
            let bytes = encode_response(&reply)?;
            write_frame_bytes(&mut write_half, bytes).await?;
        }
        DaemonRequest::SetFocus { focus } => {
            ctx.backend.on_focus(None, focus);
            let bytes = encode_response(&DaemonResponse::<Ev>::Ack {
                ok: true,
                error: None,
            })?;
            write_frame_bytes(&mut write_half, bytes).await?;
        }
        DaemonRequest::Nudge { cmd, focus } => {
            if let Some(f) = focus {
                ctx.backend.on_focus(None, f);
            }
            let reply = match cmd {
                Some(c) => match ctx.backend.on_command(c) {
                    Ok(()) => DaemonResponse::<Ev>::Ack {
                        ok: true,
                        error: None,
                    },
                    Err(err) => DaemonResponse::<Ev>::Ack {
                        ok: false,
                        error: Some(err),
                    },
                },
                None => DaemonResponse::<Ev>::Ack {
                    ok: true,
                    error: None,
                },
            };
            let bytes = encode_response(&reply)?;
            write_frame_bytes(&mut write_half, bytes).await?;
        }
        DaemonRequest::Shutdown => {
            if let Ok(bytes) = encode_response(&DaemonResponse::<Ev>::Ack {
                ok: true,
                error: None,
            }) {
                let _ = write_frame_bytes(&mut write_half, bytes).await;
            }
            let _ = ctx.shutdown_tx.send(true);
        }
        DaemonRequest::DisableIdleShutdown => {
            ctx.shared.idle_exit_disabled.store(true, Ordering::SeqCst);
            let bytes = encode_response(&DaemonResponse::<Ev>::Ack {
                ok: true,
                error: None,
            })?;
            write_frame_bytes(&mut write_half, bytes).await?;
        }
        DaemonRequest::Subscribe => {
            run_subscriber_session::<Cmd, Focus, Ev, B>(&mut reader, &mut write_half, &mut ctx)
                .await?;
        }
    }

    Ok(())
}

async fn run_subscriber_session<Cmd, Focus, Ev, B>(
    reader: &mut BufReader<tokio::io::ReadHalf<IpcStream>>,
    write_half: &mut WriteHalf<IpcStream>,
    ctx: &mut ConnectionContext<Ev, B>,
) -> Result<()>
where
    Cmd: DeserializeOwned + Send + 'static,
    Focus: DeserializeOwned + Send + 'static,
    Ev: Clone + Serialize + Send + 'static,
    B: DaemonBackend<Cmd, Focus, Ev>,
{
    let sub_guard =
        SubscriberGuard::<Cmd, Focus, Ev, B>::acquire(&ctx.shared, Arc::clone(&ctx.backend));
    let client_id = sub_guard.client_id;
    let mut broadcast_rx = ctx.broadcast_tx.subscribe();

    let mut status = ctx.shared.snapshot_status();
    ctx.backend.populate_status_extra(&mut status);
    let sub_bytes = encode_response(&DaemonResponse::<Ev>::Subscribed(status.clone()))?;
    write_frame_bytes(write_half, sub_bytes).await?;

    let attach_backend = Arc::clone(&ctx.backend);
    let attach_status = status;
    if let Ok(replay_events) = tokio::task::spawn_blocking(move || {
        attach_backend.on_client_attached(client_id, &attach_status)
    })
    .await
    {
        for ev in replay_events {
            let Ok(bytes) = encode_response(&DaemonResponse::Event(ev)) else {
                continue;
            };
            if write_frame_bytes(write_half, bytes).await.is_err() {
                return Ok(());
            }
        }
    }

    loop {
        if *ctx.shutdown_rx.borrow() {
            break;
        }
        tokio::select! {
            _ = ctx.shutdown_rx.changed() => {
                if *ctx.shutdown_rx.borrow() {
                    break;
                }
            }
            line = read_limited_line_with_max(reader, ctx.max_frame_bytes) => {
                match line {
                    Ok(Some(raw)) => {
                        match serde_json::from_str::<DaemonRequest<Cmd, Focus>>(&raw) {
                            Ok(DaemonRequest::Command { cmd }) => {
                                if let Err(error) = ctx.backend.on_command(cmd) {
                                    if !write_command_failure::<Ev>(write_half, error).await {
                                        break;
                                    }
                                }
                            }
                            Ok(DaemonRequest::SetFocus { focus }) => {
                                ctx.backend.on_focus(Some(client_id), focus);
                            }
                            Ok(DaemonRequest::Nudge { cmd, focus }) => {
                                if let Some(f) = focus {
                                    ctx.backend.on_focus(Some(client_id), f);
                                }
                                if let Some(Err(error)) = cmd.map(|c| ctx.backend.on_command(c)) {
                                    if !write_command_failure::<Ev>(write_half, error).await {
                                        break;
                                    }
                                }
                            }
                            Ok(DaemonRequest::Ping) => {
                                let Ok(bytes) = encode_response(&DaemonResponse::<Ev>::Pong) else {
                                    break;
                                };
                                if write_frame_bytes(write_half, bytes).await.is_err() {
                                    break;
                                }
                            }
                            Ok(DaemonRequest::Status) => {
                                let mut st = ctx.shared.snapshot_status();
                                ctx.backend.populate_status_extra(&mut st);
                                let Ok(bytes) = encode_response(&DaemonResponse::<Ev>::Status(st)) else {
                                    break;
                                };
                                if write_frame_bytes(write_half, bytes).await.is_err() {
                                    break;
                                }
                            }
                            Ok(
                                DaemonRequest::Shutdown
                                | DaemonRequest::Subscribe
                                | DaemonRequest::DisableIdleShutdown,
                            ) => {}
                            Err(_) => {
                                if let Ok(bytes) = encode_response(&DaemonResponse::<Ev>::Error {
                                    message: "invalid_frame".into(),
                                }) {
                                    let _ = write_frame_bytes(write_half, bytes).await;
                                }
                                break;
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                        if let Ok(bytes) = encode_response(&DaemonResponse::<Ev>::Error {
                            message: "frame_too_large".into(),
                        }) {
                            let _ = write_frame_bytes(write_half, bytes).await;
                        }
                        break;
                    }
                    Err(_) => break,
                }
            }
            ev_res = broadcast_rx.recv() => {
                match ev_res {
                    Ok(ev) => {
                        let Ok(bytes) = encode_response(&DaemonResponse::Event(ev)) else {
                            continue;
                        };
                        if write_frame_bytes(write_half, bytes).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        let lag_backend = Arc::clone(&ctx.backend);
                        if let Ok(catchup) = tokio::task::spawn_blocking(move || {
                            lag_backend.on_subscriber_lagged(skipped)
                        })
                        .await
                        {
                            for ev in catchup {
                                let Ok(bytes) = encode_response(&DaemonResponse::Event(ev)) else {
                                    continue;
                                };
                                if write_frame_bytes(write_half, bytes).await.is_err() {
                                    return Ok(());
                                }
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }

    drop(sub_guard);
    Ok(())
}
