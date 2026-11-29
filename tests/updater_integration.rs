#![cfg(feature = "updater")]

use std::sync::Arc;

use bitefoundry_runtime::{
    hex_encode,
    updater::{append_ext_suffix, check_or_apply_update_at, UpdaterConfig},
};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn sample_config() -> UpdaterConfig {
    UpdaterConfig::new(
        "teams",
        "teams-cli",
        "0.2.0",
        "BiteFoundry/teams",
        ["TEAMS_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"],
    )
}

async fn spawn_mock_http_server(
    handler: impl Fn(String, String) -> (u16, &'static str, Vec<u8>) + Send + Sync + 'static,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                let (status, content_type, body) = handler(path, req);
                let reason = match status {
                    200 => "OK",
                    401 => "Unauthorized",
                    _ => "Error",
                };
                let header = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    (format!("http://{addr}"), task)
}

#[tokio::test]
async fn mock_release_check_and_atomic_replace() {
    let cfg = sample_config();
    let asset_name = if cfg!(windows) { "teams.exe" } else { "teams" }.to_string();
    let new_binary = b"NEW-TEAMS-BINARY-V9.9.9".to_vec();
    let digest = hex_encode(Sha256::digest(&new_binary));
    let sums_text = format!("{digest}  {asset_name}\n");

    let asset_name_h = asset_name.clone();
    let new_binary_h = new_binary.clone();
    let sums_h = sums_text.clone();
    let (base_url, server) = spawn_mock_http_server(move |path, req| {
        let host = req
            .lines()
            .find_map(|l| l.strip_prefix("host: ").or_else(|| l.strip_prefix("Host: ")))
            .unwrap_or("127.0.0.1")
            .trim()
            .to_string();
        let base = format!("http://{host}");
        match path.as_str() {
            "/repos/BiteFoundry/teams/releases/latest" => {
                if !req
                    .to_ascii_lowercase()
                    .contains("authorization: bearer secret-gh-token")
                {
                    return (401, "text/plain", b"unauthorized".to_vec());
                }
                let json = format!(
                    r#"{{"tag_name":"v9.9.9","html_url":"{base}/releases/v9.9.9","assets":[{{"name":"{asset_name_h}","size":{},"url":"{base}/assets/binary","browser_download_url":"{base}/download/binary"}},{{"name":"SHA256SUMS.txt","size":{},"url":"{base}/assets/sums","browser_download_url":"{base}/download/sums"}}]}}"#,
                    new_binary_h.len(),
                    sums_h.len()
                );
                (200, "application/json", json.into_bytes())
            }
            "/assets/binary" | "/download/binary" => {
                (200, "application/octet-stream", new_binary_h.clone())
            }
            "/assets/sums" | "/download/sums" => (200, "text/plain", sums_h.as_bytes().to_vec()),
            _ => (404, "text/plain", b"not found".to_vec()),
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let fake_exe = tmp.path().join(&asset_name);
    std::fs::write(&fake_exe, b"OLD-TEAMS-BINARY-V0.2.0").unwrap();

    // check_only = true leaves binary untouched
    let check_res = check_or_apply_update_at(
        &cfg,
        None,
        &base_url,
        "",
        true,
        false,
        &fake_exe,
        Some("secret-gh-token".to_string()),
    )
    .await
    .unwrap();
    assert!(check_res.update_available);
    assert!(!check_res.updated);
    assert_eq!(check_res.latest_version, "9.9.9");
    assert_eq!(
        std::fs::read(&fake_exe).unwrap(),
        b"OLD-TEAMS-BINARY-V0.2.0"
    );

    // check_only = false downloads, verifies SHA-256, and swaps atomically
    let apply_res = check_or_apply_update_at(
        &cfg,
        None,
        &base_url,
        "BiteFoundry/teams",
        false,
        false,
        &fake_exe,
        Some("secret-gh-token".to_string()),
    )
    .await
    .unwrap();
    assert!(apply_res.updated);
    assert_eq!(std::fs::read(&fake_exe).unwrap(), new_binary);
    let old_exe = append_ext_suffix(&fake_exe, ".old");
    if cfg!(unix) {
        assert!(!old_exe.exists());
    } else {
        assert_eq!(std::fs::read(&old_exe).unwrap(), b"OLD-TEAMS-BINARY-V0.2.0");
    }
    assert!(!append_ext_suffix(&fake_exe, ".new").exists());

    server.abort();
}

#[tokio::test]
async fn apply_update_aborts_on_checksum_mismatch_or_missing_sums() {
    let cfg = sample_config();
    let asset_name = if cfg!(windows) { "teams.exe" } else { "teams" }.to_string();

    // 1. Checksum mismatch
    let asset_name_m = asset_name.clone();
    let (mismatch_url, srv1) = spawn_mock_http_server(move |path, req| {
        let host = req
            .lines()
            .find_map(|l| l.strip_prefix("host: ").or_else(|| l.strip_prefix("Host: ")))
            .unwrap_or("127.0.0.1")
            .trim()
            .to_string();
        let base = format!("http://{host}");
        match path.as_str() {
            "/repos/BiteFoundry/teams/releases/latest" => {
                let json = format!(
                    r#"{{"tag_name":"v9.9.9","html_url":"{base}/v9.9.9","assets":[{{"name":"{asset_name_m}","size":15,"url":"{base}/bin","browser_download_url":"{base}/bin"}},{{"name":"SHA256SUMS.txt","size":80,"url":"{base}/sums","browser_download_url":"{base}/sums"}}]}}"#
                );
                (200, "application/json", json.into_bytes())
            }
            "/bin" => (200, "application/octet-stream", b"CORRUPTED-BYTES".to_vec()),
            "/sums" => (
                200,
                "text/plain",
                format!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  {asset_name_m}\n")
                    .into_bytes(),
            ),
            _ => (404, "text/plain", b"not found".to_vec()),
        }
    })
    .await;

    let tmp = tempfile::tempdir().unwrap();
    let fake_exe = tmp.path().join(&asset_name);
    std::fs::write(&fake_exe, b"ORIGINAL-SAFE-BINARY").unwrap();

    let err = check_or_apply_update_at(
        &cfg,
        None,
        &mismatch_url,
        "BiteFoundry/teams",
        false,
        false,
        &fake_exe,
        None,
    )
    .await
    .unwrap_err();
    assert!(format!("{err:#}").contains("SHA-256"), "{err:#}");
    assert_eq!(std::fs::read(&fake_exe).unwrap(), b"ORIGINAL-SAFE-BINARY");
    srv1.abort();

    // 2. Missing SHA256SUMS.txt
    let asset_name_s = asset_name.clone();
    let (missing_url, srv2) = spawn_mock_http_server(move |path, _| match path.as_str() {
        "/repos/BiteFoundry/teams/releases/latest" => {
            let json = format!(
                r#"{{"tag_name":"v9.9.9","html_url":"https://example.test/v9.9.9","assets":[{{"name":"{asset_name_s}","size":10,"url":"","browser_download_url":""}}]}}"#
            );
            (200, "application/json", json.into_bytes())
        }
        _ => (404, "text/plain", b"not found".to_vec()),
    })
    .await;

    let err = check_or_apply_update_at(
        &cfg,
        None,
        &missing_url,
        "BiteFoundry/teams",
        false,
        false,
        &fake_exe,
        None,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("missing SHA256SUMS.txt"), "{err}");
    assert_eq!(std::fs::read(&fake_exe).unwrap(), b"ORIGINAL-SAFE-BINARY");
    srv2.abort();
}
