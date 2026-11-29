#![cfg(feature = "daemon")]

use std::time::Duration;

use bitefoundry_runtime::daemon::{
    bind_ipc_listener, connect_ipc, ipc_json_roundtrip, probe_endpoint_fast, read_limited_line,
    write_json_line, FastProbeResult, IpcTransportConfig, DEFAULT_IPC_CONNECT_TIMEOUT,
};
use serde::{Deserialize, Serialize};
use tokio::io::BufReader;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PingReq {
    msg: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PongResp {
    reply: String,
}

#[tokio::test]
async fn bind_probe_and_json_roundtrip_over_native_ipc_and_tcp() {
    let tmp = tempfile::tempdir().unwrap();
    for allow_native in [true, false] {
        let cfg = IpcTransportConfig::new("bf-rt-test", "test.sock")
            .with_windows_named_pipe(allow_native)
            .with_unix_socket(allow_native);
        let mut bound = bind_ipc_listener(&cfg, tmp.path()).await.unwrap();
        let transport = bound.transport.clone();
        let endpoint = bound.endpoint.clone();
        if !allow_native {
            assert_eq!(transport, "tcp");
        }

        let server = tokio::spawn(async move {
            // Accept fast probe + real JSON request (up to 2 connections).
            for _ in 0..2 {
                let Ok(stream) = bound.listener.accept().await else {
                    break;
                };
                let (r, mut w) = tokio::io::split(stream);
                let mut reader = BufReader::new(r);
                if let Ok(Some(line)) = read_limited_line(&mut reader).await {
                    if let Ok(req) = serde_json::from_str::<PingReq>(&line) {
                        let _ = write_json_line(
                            &mut w,
                            &PongResp {
                                reply: format!("pong:{}", req.msg),
                            },
                        )
                        .await;
                        break;
                    }
                }
            }
        });

        assert_eq!(
            probe_endpoint_fast(&cfg, &transport, &endpoint),
            FastProbeResult::Alive
        );

        let resp: PongResp = ipc_json_roundtrip(
            &cfg,
            &transport,
            &endpoint,
            &PingReq {
                msg: "hello".into(),
            },
            DEFAULT_IPC_CONNECT_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(
            resp,
            PongResp {
                reply: "pong:hello".into()
            }
        );

        server.await.unwrap();
        if let Some(sock) = bound.unix_socket_path {
            let _ = std::fs::remove_file(sock);
        }
    }
}

#[tokio::test]
async fn connect_ipc_rejects_non_loopback_tcp() {
    let cfg = IpcTransportConfig::new("bf-rt-test", "test.sock");
    let err = connect_ipc(&cfg, "tcp", "192.0.2.1:9999", Duration::from_millis(50))
        .await
        .err()
        .expect("must reject non-loopback");
    assert!(err.to_string().contains("non-loopback"));
}
