use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use crate::store::{MemoryTokenStore, TokenStore};

use super::{M365AppSpec, M365AuthManager, M365Tokens};

fn test_spec() -> M365AppSpec {
    M365AppSpec {
        app_name: "Test M365 CLI".into(),
        default_client_id: "client-123".into(),
        default_tenant_id: "tenant-abc".into(),
        scopes: vec!["User.Read".into(), "offline_access".into()],
        keyring_service: "test-m365-cli".into(),
        fallback_path: std::path::PathBuf::from("unused.json"),
        extra_ca_env: "TEST_M365_EXTRA_CA_PEM".into(),
        external_env_prefix: "TEST_M365_UNUSED".into(),
    }
}

#[tokio::test]
async fn single_flight_401_refresh_executes_once_and_rotates_refresh_token() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_srv = Arc::clone(&hits);

    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            hits_srv.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            tokio::time::sleep(Duration::from_millis(40)).await;
            let body = r#"{"access_token":"rotated-access-2","refresh_token":"rotated-rt-2","expires_in":3600,"scope":"User.Read"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let initial = M365Tokens {
        access_token: "stale-access-1".into(),
        refresh_token: Some("rt-1".into()),
        expires_at_unix: chrono::Utc::now().timestamp() + 10,
        scope: Some("User.Read".into()),
        tenant_id: "tenant-abc".into(),
        client_id: "client-123".into(),
        account_hint: Some("alice@contoso.com".into()),
    };
    let store = Arc::new(MemoryTokenStore::with_value(initial));
    let mgr = M365AuthManager::with_store(test_spec(), store.clone())
        .unwrap()
        .with_auth_base_url(format!("http://{addr}"));

    let mgr1 = mgr.clone();
    let mgr2 = mgr.clone();
    let (r1, r2) = tokio::join!(
        mgr1.refresh_on_401("stale-access-1"),
        mgr2.refresh_on_401("stale-access-1"),
    );
    let t1 = r1.unwrap();
    let t2 = r2.unwrap();
    assert_eq!(t1.access_token, "rotated-access-2");
    assert_eq!(t2.access_token, "rotated-access-2");
    assert_eq!(t1.refresh_token.as_deref(), Some("rotated-rt-2"));
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        store.load().unwrap().unwrap().refresh_token.as_deref(),
        Some("rotated-rt-2")
    );

    server.abort();
}

#[tokio::test]
async fn client_credentials_login_stores_tokens() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        let body = r#"{"access_token":"cc-tok-1","expires_in":1800}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
    });

    let store = Arc::new(MemoryTokenStore::<M365Tokens>::new());
    let mgr = M365AuthManager::with_store(test_spec(), store.clone())
        .unwrap()
        .with_auth_base_url(format!("http://{addr}"));

    let tok = mgr
        .login_client_credentials(None, None, "my-secret")
        .await
        .unwrap();
    assert_eq!(tok.access_token, "cc-tok-1");
    assert_eq!(mgr.valid_access_token().await.unwrap(), "cc-tok-1");
    mgr.logout().await.unwrap();
    assert!(store.load().unwrap().is_none());

    server.await.unwrap();
}

#[test]
fn with_store_fails_on_malformed_required_extra_ca() {
    let mut spec = test_spec();
    spec.extra_ca_env = "TEST_M365_MALFORMED_EXTRA_CA_PEM".into();
    std::env::set_var(
        &spec.extra_ca_env,
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
    );
    let store = Arc::new(MemoryTokenStore::<M365Tokens>::new());
    let err = M365AuthManager::with_store(spec, store)
        .err()
        .expect("malformed required extra CA must fail construction");
    assert!(
        err.to_string().contains("TEST_M365_MALFORMED_EXTRA_CA_PEM"),
        "{err}"
    );
}

#[tokio::test]
async fn reading_cached_valid_token_does_not_build_http_client() {
    let valid = M365Tokens {
        access_token: "cached-access".into(),
        refresh_token: Some("rt-1".into()),
        expires_at_unix: chrono::Utc::now().timestamp() + 3600,
        scope: Some("User.Read".into()),
        tenant_id: "tenant-abc".into(),
        client_id: "client-123".into(),
        account_hint: None,
    };
    let store = Arc::new(MemoryTokenStore::with_value(valid));
    let mgr = M365AuthManager::with_store(test_spec(), store).unwrap();

    assert_eq!(mgr.valid_access_token().await.unwrap(), "cached-access");
    assert!(mgr.http.get().is_none());
}

#[test]
fn m365_tokens_is_expired_within_and_redacts_debug() {
    let now = chrono::Utc::now().timestamp();
    let tok = M365Tokens {
        access_token: "super-secret-access".into(),
        refresh_token: Some("super-secret-refresh".into()),
        expires_at_unix: now + 120,
        scope: Some("User.Read offline_access".into()),
        tenant_id: "common".into(),
        client_id: "client-1".into(),
        account_hint: Some("alice@contoso.com".into()),
    };

    assert!(!tok.is_expired_within(Duration::from_secs(60)));
    assert!(tok.is_expired_within(Duration::from_secs(120)));
    assert!(tok.is_expired_within(Duration::from_secs(300)));
    assert!(tok.has_refresh_token());

    let dbg = format!("{tok:?}");
    assert!(!dbg.contains("super-secret-access"), "{dbg}");
    assert!(!dbg.contains("super-secret-refresh"), "{dbg}");
    assert!(dbg.contains("[REDACTED]"), "{dbg}");
}

#[test]
fn m365_tokens_deserializes_legacy_credentials_aliases() {
    let legacy = r#"{
        "access_token": "tok-legacy",
        "refresh_token": "rt-legacy",
        "expires_at": 1950000000,
        "tenant_id": "t-1",
        "client_id": "c-1",
        "user_email": "bob@contoso.com"
    }"#;
    let parsed: M365Tokens = serde_json::from_str(legacy).unwrap();
    assert_eq!(parsed.expires_at_unix, 1_950_000_000);
    assert_eq!(parsed.account_hint.as_deref(), Some("bob@contoso.com"));
    assert!(!parsed.is_expired_within_at(1_949_999_900, Duration::from_secs(60)));
    assert!(parsed.is_expired_within_at(1_949_999_950, Duration::from_secs(60)));
}
