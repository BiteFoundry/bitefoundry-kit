#![cfg(feature = "daemon")]

use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use bitefoundry_runtime::daemon::{
    connect_ipc, ensure_daemon_started_at, ensure_daemon_started_with_exit_handler,
    format_unix_rfc3339, ipc_roundtrip, is_daemon_alive_fast_at, nudge_daemon_at, ping_daemon_at,
    query_daemon_status_at, read_limited_line, stop_daemon_at,
    stop_daemon_if_incompatible_scope_at, try_connect_tui_at, write_secret_file_atomic,
    AuthenticatedRequest, ChannelDaemonBackend, DaemonBackend, DaemonBindOutcome, DaemonClient,
    DaemonHost, DaemonHostConfig, DaemonPaths, DaemonRequest, DaemonResponse, DaemonRuntimeInfo,
    DaemonStartConfig, DaemonStatus, IpcTransportConfig, ScopeMatchPolicy, SyncStatusSnapshot,
    TuiConnectOptions, AUTO_SPAWN_ENV, DEFAULT_IPC_CONNECT_TIMEOUT,
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    sync::{mpsc, watch},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TestCmd {
    SyncNow,
    FailWith { reason: String },
    LocalShutdown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct TestFocus {
    target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TestEvent {
    SyncState { busy: bool, summary: String },
    ItemsUpdated { count: usize },
    ReplaySnapshot { label: String },
    LagCatchup { skipped: u64 },
    SyncError { message: String },
}

#[derive(Default)]
struct RecordingBackend {
    commands: Mutex<Vec<TestCmd>>,
    focus_updates: Mutex<Vec<(Option<u64>, TestFocus)>>,
    attached_ids: Mutex<Vec<u64>>,
    detached: Mutex<Vec<(u64, usize)>>,
    shutdown_called: AtomicBool,
    replay_on_attach: Mutex<Vec<TestEvent>>,
    extra_label: Mutex<Option<String>>,
    lag_count: AtomicUsize,
}

impl DaemonBackend<TestCmd, TestFocus, TestEvent> for Arc<RecordingBackend> {
    fn on_command(&self, cmd: TestCmd) -> std::result::Result<(), String> {
        if let TestCmd::FailWith { ref reason } = cmd {
            return Err(reason.clone());
        }
        self.commands.lock().unwrap().push(cmd);
        Ok(())
    }

    fn on_focus(&self, client_id: Option<u64>, focus: TestFocus) {
        self.focus_updates.lock().unwrap().push((client_id, focus));
    }

    fn apply_event_to_status(&self, event: &TestEvent, status: &mut SyncStatusSnapshot) {
        match event {
            TestEvent::SyncState { busy, summary } => {
                status.sync_busy = *busy;
                status.sync_summary = summary.clone();
            }
            TestEvent::ItemsUpdated { count } => {
                status.last_sync_at = Some("2026-01-01T00:00:00Z".to_string());
                status.last_error = None;
                status.extra = serde_json::json!({ "items": count });
            }
            TestEvent::SyncError { message } => {
                status.last_error = Some(message.clone());
            }
            TestEvent::ReplaySnapshot { .. } | TestEvent::LagCatchup { .. } => {}
        }
    }

    fn populate_status_extra(&self, status: &mut DaemonStatus) {
        if let Some(ref label) = *self.extra_label.lock().unwrap() {
            if !status.extra.is_object() {
                status.extra = serde_json::json!({});
            }
            if let Some(map) = status.extra.as_object_mut() {
                map.insert("service".into(), serde_json::Value::String(label.clone()));
            }
        }
    }

    fn on_client_attached(&self, client_id: u64, _status: &DaemonStatus) -> Vec<TestEvent> {
        self.attached_ids.lock().unwrap().push(client_id);
        self.replay_on_attach.lock().unwrap().clone()
    }

    fn on_client_detached(&self, client_id: u64, remaining_clients: usize) {
        self.detached
            .lock()
            .unwrap()
            .push((client_id, remaining_clients));
    }

    fn on_subscriber_lagged(&self, skipped: u64) -> Vec<TestEvent> {
        self.lag_count.fetch_add(1, Ordering::SeqCst);
        vec![TestEvent::LagCatchup { skipped }]
    }

    fn on_shutdown(&self) {
        self.shutdown_called.store(true, Ordering::SeqCst);
    }
}

fn test_transport(allow_native: bool) -> IpcTransportConfig {
    IpcTransportConfig::new("bf-daemon-test", "test-daemon.sock")
        .with_windows_named_pipe(allow_native)
        .with_unix_socket(allow_native)
}

#[tokio::test]
async fn end_to_end_rpc_roundtrip_over_native_ipc_and_tcp() {
    for allow_native in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let paths = DaemonPaths::prefixed(tmp.path(), "demo");
        let transport = test_transport(allow_native);
        let backend = Arc::new(RecordingBackend::default());
        *backend.extra_label.lock().unwrap() = Some("demo-svc".to_string());

        let host_cfg = DaemonHostConfig::new(paths.clone(), transport.clone(), "0.4.0")
            .with_scope(Some("user-42".to_string()))
            .with_runtime_extra(serde_json::json!({ "vault": "main" }))
            .with_signals(false);

        let host =
            DaemonHost::<TestCmd, TestFocus, TestEvent, _>::bind(host_cfg, Arc::clone(&backend))
                .await
                .unwrap();

        assert!(paths.state_file.exists());
        assert_eq!(host.info().scope.as_deref(), Some("user-42"));
        assert_eq!(host.info().extra, serde_json::json!({ "vault": "main" }));
        if !allow_native {
            assert_eq!(host.info().transport, "tcp");
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&paths.state_file)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let handle = host.handle();
        let server_task = tokio::spawn(host.serve());

        assert!(is_daemon_alive_fast_at(
            &paths,
            &transport,
            Some("0.4.0"),
            Some("user-42"),
            ScopeMatchPolicy::Permissive,
        ));
        assert!(!is_daemon_alive_fast_at(
            &paths,
            &transport,
            Some("9.9.9"),
            Some("user-42"),
            ScopeMatchPolicy::Permissive,
        ));
        assert!(!is_daemon_alive_fast_at(
            &paths,
            &transport,
            Some("0.4.0"),
            Some("other-user"),
            ScopeMatchPolicy::Permissive,
        ));

        assert!(
            ping_daemon_at(&paths, &transport, DEFAULT_IPC_CONNECT_TIMEOUT)
                .await
                .unwrap()
        );

        handle.publish_event(TestEvent::SyncState {
            busy: true,
            summary: "Syncing...".to_string(),
        });
        handle.publish_event(TestEvent::ItemsUpdated { count: 7 });

        let status = query_daemon_status_at(&paths, &transport).await.unwrap();
        assert!(status.running);
        assert_eq!(status.pid, Some(std::process::id()));
        assert_eq!(status.version.as_deref(), Some("0.4.0"));
        assert_eq!(status.scope.as_deref(), Some("user-42"));
        assert_eq!(status.attached_clients, 0);
        assert!(status.sync_busy);
        assert_eq!(status.sync_summary, "Syncing...");
        assert_eq!(status.last_sync_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(
            status.extra,
            serde_json::json!({ "items": 7, "service": "demo-svc" })
        );

        let ok_reply = ipc_roundtrip::<TestCmd, TestFocus, TestEvent>(
            &paths,
            &transport,
            DaemonRequest::Command {
                cmd: TestCmd::SyncNow,
            },
            DEFAULT_IPC_CONNECT_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(
            ok_reply,
            Some(DaemonResponse::Ack {
                ok: true,
                error: None,
            })
        );

        let err_reply = ipc_roundtrip::<TestCmd, TestFocus, TestEvent>(
            &paths,
            &transport,
            DaemonRequest::Command {
                cmd: TestCmd::FailWith {
                    reason: "boom".into(),
                },
            },
            DEFAULT_IPC_CONNECT_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(
            err_reply,
            Some(DaemonResponse::Ack {
                ok: false,
                error: Some("boom".into()),
            })
        );

        let focus_reply = ipc_roundtrip::<TestCmd, TestFocus, TestEvent>(
            &paths,
            &transport,
            DaemonRequest::SetFocus {
                focus: TestFocus {
                    target: Some("chat-1".into()),
                },
            },
            DEFAULT_IPC_CONNECT_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(
            focus_reply,
            Some(DaemonResponse::Ack {
                ok: true,
                error: None,
            })
        );

        assert!(nudge_daemon_at(
            &paths,
            &transport,
            Some(TestCmd::SyncNow),
            Some(TestFocus {
                target: Some("chat-2".into()),
            }),
        )
        .await
        .unwrap());

        assert_eq!(
            *backend.commands.lock().unwrap(),
            vec![TestCmd::SyncNow, TestCmd::SyncNow]
        );
        assert_eq!(
            *backend.focus_updates.lock().unwrap(),
            vec![
                (
                    None,
                    TestFocus {
                        target: Some("chat-1".into()),
                    }
                ),
                (
                    None,
                    TestFocus {
                        target: Some("chat-2".into()),
                    }
                ),
            ]
        );

        assert!(stop_daemon_at(&paths, &transport).await.unwrap());
        server_task.await.unwrap().unwrap();
        assert!(backend.shutdown_called.load(Ordering::SeqCst));
        assert!(!paths.state_file.exists());
        assert!(
            !query_daemon_status_at(&paths, &transport)
                .await
                .unwrap()
                .running
        );
    }
}

#[tokio::test]
async fn streaming_tui_subscribers_receive_replay_broadcasts_lag_catchup_and_track_client_count() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = DaemonPaths::prefixed(tmp.path(), "stream");
    let transport = test_transport(true);
    let backend = Arc::new(RecordingBackend::default());
    backend
        .replay_on_attach
        .lock()
        .unwrap()
        .push(TestEvent::ReplaySnapshot {
            label: "initial".into(),
        });

    let host_cfg = DaemonHostConfig::new(paths.clone(), transport.clone(), "0.4.0")
        .with_scope(Some("acct-1".into()))
        .with_broadcast_capacity(2)
        .with_signals(false);

    let host = DaemonHost::<TestCmd, TestFocus, TestEvent, _>::bind(host_cfg, Arc::clone(&backend))
        .await
        .unwrap();
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<TestEvent>();
    let server_task = tokio::spawn(host.serve_with_events(ev_rx));

    let opts = TuiConnectOptions::new()
        .with_version("0.4.0")
        .with_scope(Some("acct-1"))
        .with_scope_policy(ScopeMatchPolicy::RequireDaemonScopeWhenExpected);
    let mut client1 =
        try_connect_tui_at::<TestCmd, TestFocus, TestEvent>(&paths, &transport, &opts)
            .await
            .expect("client1 should attach");
    assert!(client1.status().running);
    assert_eq!(client1.status().attached_clients, 1);
    assert_eq!(
        client1.recv_event().await.unwrap(),
        Some(TestEvent::ReplaySnapshot {
            label: "initial".into(),
        })
    );

    let client2 = try_connect_tui_at::<TestCmd, TestFocus, TestEvent>(&paths, &transport, &opts)
        .await
        .expect("client2 should attach");
    assert_eq!(client2.status().attached_clients, 2);
    let mut chans2 = client2.into_channels(TestFocus::default(), |cmd| {
        !matches!(cmd, TestCmd::LocalShutdown)
    });
    assert_eq!(
        chans2.events_rx.recv().await,
        Some(TestEvent::ReplaySnapshot {
            label: "initial".into(),
        })
    );

    ev_tx.send(TestEvent::ItemsUpdated { count: 12 }).unwrap();
    assert_eq!(
        client1.recv_event().await.unwrap(),
        Some(TestEvent::ItemsUpdated { count: 12 })
    );
    assert_eq!(
        chans2.events_rx.recv().await,
        Some(TestEvent::ItemsUpdated { count: 12 })
    );

    client1.ping().await.unwrap();
    assert_eq!(
        client1.recv_frame().await.unwrap(),
        Some(DaemonResponse::Pong)
    );
    client1.send_command(TestCmd::SyncNow).await.unwrap();
    client1
        .set_focus(TestFocus {
            target: Some("room-A".into()),
        })
        .await
        .unwrap();

    chans2.cmd_tx.send(TestCmd::LocalShutdown).unwrap();
    chans2.cmd_tx.send(TestCmd::SyncNow).unwrap();
    chans2
        .focus_tx
        .send(TestFocus {
            target: Some("room-B".into()),
        })
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if backend.commands.lock().unwrap().len() >= 2
            && backend.focus_updates.lock().unwrap().len() >= 2
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        *backend.commands.lock().unwrap(),
        vec![TestCmd::SyncNow, TestCmd::SyncNow]
    );
    assert_eq!(backend.focus_updates.lock().unwrap().len(), 2);

    // Burst past broadcast_capacity(2) to trigger lag catch-up on client1.
    for i in 0..8 {
        ev_tx.send(TestEvent::ItemsUpdated { count: i }).unwrap();
    }
    let mut saw_lag_catchup = false;
    for _ in 0..12 {
        match tokio::time::timeout(Duration::from_millis(500), client1.recv_event()).await {
            Ok(Ok(Some(TestEvent::LagCatchup { skipped }))) if skipped > 0 => {
                saw_lag_catchup = true;
                break;
            }
            Ok(Ok(Some(_))) => continue,
            _ => break,
        }
    }
    assert!(saw_lag_catchup || backend.lag_count.load(Ordering::SeqCst) > 0);

    drop(client1);
    wait_for_attached_clients(&paths, &transport, 1).await;
    drop(chans2);
    wait_for_attached_clients(&paths, &transport, 0).await;

    let detached = backend.detached.lock().unwrap().clone();
    assert_eq!(detached.len(), 2);
    assert_eq!(detached.last().map(|(_, rem)| *rem), Some(0));

    assert!(stop_daemon_at(&paths, &transport).await.unwrap());
    server_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn subscriber_command_failures_get_failed_ack_and_stream_continues() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = DaemonPaths::prefixed(tmp.path(), "sub-ack");
    let transport = test_transport(true);
    let backend = Arc::new(RecordingBackend::default());
    let host_cfg =
        DaemonHostConfig::new(paths.clone(), transport.clone(), "0.9.0").with_signals(false);
    let host = DaemonHost::<TestCmd, TestFocus, TestEvent, _>::bind(host_cfg, Arc::clone(&backend))
        .await
        .unwrap();
    let handle = host.handle();
    let server_task = tokio::spawn(host.serve());
    let mut client = try_connect_tui_at::<TestCmd, TestFocus, TestEvent>(
        &paths,
        &transport,
        &TuiConnectOptions::new(),
    )
    .await
    .expect("subscriber should attach");

    client
        .send_command(TestCmd::FailWith {
            reason: "command boom".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        next_frame(&mut client).await,
        DaemonResponse::Ack {
            ok: false,
            error: Some("command boom".into()),
        }
    );

    let focus = TestFocus {
        target: Some("chat-9".into()),
    };
    client
        .send_nudge(
            Some(TestCmd::FailWith {
                reason: "nudge boom".into(),
            }),
            Some(focus.clone()),
        )
        .await
        .unwrap();
    assert_eq!(
        next_frame(&mut client).await,
        DaemonResponse::Ack {
            ok: false,
            error: Some("nudge boom".into()),
        }
    );
    let last_focus = backend.focus_updates.lock().unwrap().last().cloned();
    assert!(matches!(last_focus, Some((Some(_), f)) if f == focus));

    // Successful commands and focus-only nudges stay silent: the next frame answers the ping.
    client.send_command(TestCmd::SyncNow).await.unwrap();
    client
        .send_nudge(None, Some(TestFocus::default()))
        .await
        .unwrap();
    client
        .send_nudge(Some(TestCmd::SyncNow), None)
        .await
        .unwrap();
    client.ping().await.unwrap();
    assert_eq!(next_frame(&mut client).await, DaemonResponse::Pong);

    handle.publish_event(TestEvent::ItemsUpdated { count: 3 });
    assert_eq!(
        next_frame(&mut client).await,
        DaemonResponse::Event(TestEvent::ItemsUpdated { count: 3 })
    );
    assert_eq!(
        *backend.commands.lock().unwrap(),
        vec![TestCmd::SyncNow, TestCmd::SyncNow]
    );

    drop(client);
    assert!(stop_daemon_at(&paths, &transport).await.unwrap());
    server_task.await.unwrap().unwrap();
}

async fn next_frame(
    client: &mut DaemonClient<TestCmd, TestFocus, TestEvent>,
) -> DaemonResponse<TestEvent> {
    tokio::time::timeout(Duration::from_secs(5), client.recv_frame())
        .await
        .expect("daemon frame within 5 s")
        .unwrap()
        .expect("subscriber stream still open")
}

async fn wait_for_attached_clients(
    paths: &DaemonPaths,
    transport: &IpcTransportConfig,
    expected: usize,
) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if query_daemon_status_at(paths, transport)
            .await
            .unwrap()
            .attached_clients
            == expected
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        query_daemon_status_at(paths, transport)
            .await
            .unwrap()
            .attached_clients,
        expected
    );
}

#[tokio::test]
async fn rejects_unauthorized_malformed_json_and_oversized_frames() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = DaemonPaths::prefixed(tmp.path(), "sec");
    let transport = test_transport(true);
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<TestCmd>();
    let (focus_tx, _focus_rx) = watch::channel(TestFocus::default());
    let backend = ChannelDaemonBackend::<TestCmd, TestFocus, TestEvent>::new(cmd_tx, focus_tx);

    let host_cfg = DaemonHostConfig::new(paths.clone(), transport.clone(), "0.4.0")
        .with_max_frame_bytes(256)
        .with_signals(false);
    let host = DaemonHost::bind(host_cfg, backend).await.unwrap();
    let info = host.info().clone();
    let server_task = tokio::spawn(host.serve());

    // 1. Wrong secret
    let resp = send_raw_and_read(
        &transport,
        &info,
        &serde_json::to_string(&AuthenticatedRequest::<TestCmd, TestFocus> {
            secret: "wrong-secret".into(),
            request: DaemonRequest::Ping,
        })
        .unwrap(),
    )
    .await;
    assert_eq!(
        resp,
        DaemonResponse::Error {
            message: "unauthorized".into(),
        }
    );

    // 2. Malformed JSON
    let resp = send_raw_and_read(&transport, &info, "{not valid json").await;
    assert_eq!(
        resp,
        DaemonResponse::Error {
            message: "invalid_frame".into(),
        }
    );

    // 3. Oversized frame (> 256 bytes)
    let huge = format!("{{\"secret\":\"{}\"}}", "a".repeat(512));
    let resp = send_raw_and_read(&transport, &info, &huge).await;
    assert_eq!(
        resp,
        DaemonResponse::Error {
            message: "frame_too_large".into(),
        }
    );

    assert!(stop_daemon_at(&paths, &transport).await.unwrap());
    server_task.await.unwrap().unwrap();
}

async fn send_raw_and_read(
    transport: &IpcTransportConfig,
    info: &DaemonRuntimeInfo,
    line: &str,
) -> DaemonResponse<TestEvent> {
    let stream = connect_ipc(
        transport,
        &info.transport,
        &info.endpoint,
        DEFAULT_IPC_CONNECT_TIMEOUT,
    )
    .await
    .unwrap();
    let (r, mut w) = tokio::io::split(stream);
    w.write_all(format!("{line}\n").as_bytes()).await.unwrap();
    w.flush().await.unwrap();
    let mut reader = BufReader::new(r);
    let raw = read_limited_line(&mut reader).await.unwrap().unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[tokio::test]
async fn stale_runtime_file_cleanup_and_rebind_and_already_running() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = DaemonPaths::prefixed(tmp.path(), "stale");
    let transport = test_transport(false);

    let dead_addr = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().to_string()
    };
    let stale_info = DaemonRuntimeInfo {
        pid: 999_999,
        version: "0.4.0".into(),
        transport: "tcp".into(),
        endpoint: dead_addr,
        secret: "deadbeef".into(),
        scope: Some("user-1".into()),
        started_at_unix: 1_700_000_000,
        started_at: format_unix_rfc3339(1_700_000_000),
        extra: serde_json::Value::Null,
    };
    let bytes = serde_json::to_vec_pretty(&stale_info).unwrap();

    write_secret_file_atomic(&paths.state_file, &bytes).unwrap();
    assert!(
        !query_daemon_status_at(&paths, &transport)
            .await
            .unwrap()
            .running
    );
    assert!(!paths.state_file.exists());

    write_secret_file_atomic(&paths.state_file, &bytes).unwrap();
    assert!(!stop_daemon_at(&paths, &transport).await.unwrap());
    assert!(!paths.state_file.exists());

    write_secret_file_atomic(&paths.state_file, &bytes).unwrap();
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel::<TestCmd>();
    let (focus_tx, _focus_rx) = watch::channel(TestFocus::default());
    let host_cfg = DaemonHostConfig::new(paths.clone(), transport.clone(), "0.4.0")
        .with_scope(Some("user-1".into()))
        .with_signals(false);
    let host = DaemonHost::bind(
        host_cfg.clone(),
        ChannelDaemonBackend::<TestCmd, TestFocus, TestEvent>::new(cmd_tx, focus_tx),
    )
    .await
    .unwrap();
    let server_task = tokio::spawn(host.serve());

    let (cmd_tx2, _cmd_rx2) = mpsc::unbounded_channel::<TestCmd>();
    let (focus_tx2, _focus_rx2) = watch::channel(TestFocus::default());
    let outcome = DaemonHost::try_bind(
        host_cfg,
        ChannelDaemonBackend::<TestCmd, TestFocus, TestEvent>::new(cmd_tx2, focus_tx2),
    )
    .await
    .unwrap();
    match outcome {
        DaemonBindOutcome::AlreadyRunning(status) => {
            assert!(status.running);
            assert_eq!(status.pid, Some(std::process::id()));
        }
        DaemonBindOutcome::Bound(_) => panic!("expected AlreadyRunning"),
    }

    assert!(stop_daemon_at(&paths, &transport).await.unwrap());
    server_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn scope_mismatch_stop_and_ensure_daemon_started_reuse_and_early_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = DaemonPaths::prefixed(tmp.path(), "life");
    let transport = test_transport(true);

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<TestCmd>();
    let (focus_tx, _focus_rx) = watch::channel(TestFocus::default());
    let backend = ChannelDaemonBackend::<TestCmd, TestFocus, TestEvent>::new(cmd_tx, focus_tx)
        .with_shutdown_command(|| TestCmd::LocalShutdown);

    let host_cfg = DaemonHostConfig::new(paths.clone(), transport.clone(), "0.4.0")
        .with_scope(Some("user-a".into()))
        .with_signals(false);
    let host = DaemonHost::bind(host_cfg, backend).await.unwrap();
    let server_task = tokio::spawn(host.serve());

    let start_cfg = DaemonStartConfig::new()
        .with_expected_version("0.4.0")
        .with_expected_scope(Some("user-a".into()));
    let reused = ensure_daemon_started_at(&paths, &transport, &start_cfg)
        .await
        .unwrap();
    assert!(reused.running);
    assert_eq!(reused.scope.as_deref(), Some("user-a"));

    assert!(!stop_daemon_if_incompatible_scope_at(
        &paths,
        &transport,
        "user-a",
        ScopeMatchPolicy::Permissive,
    )
    .await
    .unwrap());

    assert!(stop_daemon_if_incompatible_scope_at(
        &paths,
        &transport,
        "user-b",
        ScopeMatchPolicy::Permissive,
    )
    .await
    .unwrap());
    server_task.await.unwrap().unwrap();
    assert_eq!(cmd_rx.recv().await, Some(TestCmd::LocalShutdown));

    let (fail_prog, fail_args): (&str, Vec<&str>) = if cfg!(windows) {
        ("cmd", vec!["/C", "exit", "7"])
    } else {
        ("sh", vec!["-c", "exit 7"])
    };
    let fail_cfg = DaemonStartConfig::new()
        .with_program(fail_prog)
        .with_args(fail_args)
        .with_startup_timeout(Duration::from_secs(2))
        .with_poll_backoff(Duration::from_millis(10), Duration::from_millis(40));

    let err =
        ensure_daemon_started_with_exit_handler(&paths, &transport, &fail_cfg, |exit| async move {
            Some(format!("Not logged in (code={:?})", exit.code()))
        })
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("Not logged in (code=Some(7))"),
        "unexpected error: {err}"
    );
}

const IDLE_AFTER: Duration = Duration::from_millis(80);

async fn spawn_idle_host(
    prefix: &str,
    idle_after: Option<Duration>,
) -> (
    tempfile::TempDir,
    DaemonPaths,
    IpcTransportConfig,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    let tmp = tempfile::tempdir().unwrap();
    let paths = DaemonPaths::prefixed(tmp.path(), prefix);
    let transport = test_transport(true);
    let host_cfg = DaemonHostConfig::new(paths.clone(), transport.clone(), "0.9.0")
        .with_idle_shutdown_after(idle_after)
        .with_signals(false);
    let host = DaemonHost::<TestCmd, TestFocus, TestEvent, _>::bind(
        host_cfg,
        Arc::new(RecordingBackend::default()),
    )
    .await
    .unwrap();
    let server_task = tokio::spawn(host.serve());
    (tmp, paths, transport, server_task)
}

#[tokio::test]
async fn idle_daemon_without_clients_exits_and_removes_state_file() {
    let (_tmp, paths, _transport, server_task) =
        spawn_idle_host("idle-exit", Some(IDLE_AFTER)).await;
    assert!(paths.state_file.exists());
    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .expect("idle daemon should exit within 2 s")
        .unwrap()
        .unwrap();
    assert!(!paths.state_file.exists());
}

#[tokio::test]
async fn idle_daemon_stays_alive_while_subscriber_attached_then_exits() {
    let (_tmp, paths, transport, server_task) = spawn_idle_host("idle-sub", Some(IDLE_AFTER)).await;
    let client = try_connect_tui_at::<TestCmd, TestFocus, TestEvent>(
        &paths,
        &transport,
        &TuiConnectOptions::new(),
    )
    .await
    .expect("subscriber should attach");

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!server_task.is_finished());
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(client);

    tokio::time::timeout(Duration::from_secs(2), server_task)
        .await
        .expect("daemon should exit after the last subscriber detaches")
        .unwrap()
        .unwrap();
    assert!(!paths.state_file.exists());
}

#[tokio::test]
async fn daemon_without_idle_timeout_keeps_running() {
    let (_tmp, paths, transport, server_task) = spawn_idle_host("idle-none", None).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!server_task.is_finished());
    assert!(stop_daemon_at(&paths, &transport).await.unwrap());
    server_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn disable_idle_shutdown_keeps_idle_daemon_running() {
    let (_tmp, paths, transport, server_task) = spawn_idle_host("idle-off", Some(IDLE_AFTER)).await;
    let reply = ipc_roundtrip::<(), (), ()>(
        &paths,
        &transport,
        DaemonRequest::DisableIdleShutdown,
        DEFAULT_IPC_CONNECT_TIMEOUT,
    )
    .await
    .unwrap();
    assert!(matches!(reply, Some(DaemonResponse::Ack { ok: true, .. })));

    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!server_task.is_finished());
    assert!(stop_daemon_at(&paths, &transport).await.unwrap());
    server_task.await.unwrap().unwrap();
}

#[test]
fn auto_spawned_start_config_sets_env_marker() {
    assert!(DaemonStartConfig::new().env.is_empty());
    assert_eq!(
        DaemonStartConfig::new().auto_spawned().env,
        vec![(AUTO_SPAWN_ENV.to_string(), "1".to_string())]
    );
}
