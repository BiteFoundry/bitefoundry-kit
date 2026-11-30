use std::{sync::Mutex, time::Duration};

use super::{
    parse::now_unix_secs, parse_external_token_payload, ExternalTokenBroker, ExternalTokenConfig,
    ExternalTokenSource, ResolvedExternalToken,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn parses_json_and_raw_external_tokens_with_iso8601_expiry() {
    let json = "\u{feff}{\"accessToken\":\"Bearer tok-123\",\"expiresOn\":\"2030-01-02T03:04:05Z\",\"tenant\":\"t1\"}";
    let parsed = parse_external_token_payload(json, ExternalTokenSource::Env).unwrap();
    assert_eq!(parsed.access_token, "tok-123");
    assert_eq!(parsed.tenant_id.as_deref(), Some("t1"));
    assert_eq!(parsed.expires_at_unix, Some(1_893_553_445));
    assert!(format!("{parsed:?}").contains("[REDACTED]"));

    let raw = "  Bearer plain-tok-xyz\nignored-line";
    let parsed2 = parse_external_token_payload(raw, ExternalTokenSource::Env).unwrap();
    assert_eq!(parsed2.access_token, "plain-tok-xyz");
}

#[test]
fn broker_caches_env_and_file_by_mtime_and_len() {
    let _guard = ENV_LOCK.lock().unwrap();
    let cfg = ExternalTokenConfig::from_prefix("BFAUTH_TEST_EXT");
    std::env::remove_var(&cfg.token_env);
    std::env::remove_var(&cfg.token_file_env);
    std::env::remove_var(&cfg.refresh_cmd_env);

    let broker = ExternalTokenBroker::new(cfg.clone());
    assert!(!broker.has_external_source());

    std::env::set_var(&cfg.token_env, "Bearer env-tok-1");
    assert_eq!(broker.load_env_token().unwrap().access_token, "env-tok-1");
    std::env::set_var(&cfg.token_env, "env-tok-2");
    assert_eq!(broker.load_env_token().unwrap().access_token, "env-tok-2");
    std::env::remove_var(&cfg.token_env);
    assert!(broker.load_env_token().is_none());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("token.json");
    std::fs::write(
        &path,
        r#"{"access_token":"file-v1","expires_at":2000000000}"#,
    )
    .unwrap();

    let first = broker.load_token_file(&path).unwrap();
    assert_eq!(first.access_token, "file-v1");
    let cached = broker.load_token_file(&path).unwrap();
    assert_eq!(cached.access_token, "file-v1");

    std::fs::write(
        &path,
        r#"{"access_token":"file-v2-longer-token","expires_at":2000000100}"#,
    )
    .unwrap();
    let updated = broker.load_token_file(&path).unwrap();
    assert_eq!(updated.access_token, "file-v2-longer-token");
    assert_eq!(updated.expires_at_unix, Some(2_000_000_100));
}

#[tokio::test]
async fn refresh_via_command_executes_and_respects_failure_cooldown() {
    let cfg = ExternalTokenConfig::from_prefix("BFAUTH_TEST_CMD")
        .with_refresh_timeout(Duration::from_secs(5))
        .with_failure_cooldown(Duration::from_secs(30));

    let ok_broker = ExternalTokenBroker::new(cfg.clone())
        .with_refresh_cmd_override(Some("echo refreshed-token-99".to_string()));
    let refreshed = ok_broker.refresh_via_command(None, true).await.unwrap();
    assert_eq!(refreshed.access_token, "refreshed-token-99");
    assert_eq!(refreshed.source, ExternalTokenSource::RefreshCmd);

    let fail_broker =
        ExternalTokenBroker::new(cfg).with_refresh_cmd_override(Some("exit 1".to_string()));
    let still_valid = ResolvedExternalToken {
        access_token: "still-good".into(),
        refresh_token: None,
        expires_at_unix: Some(now_unix_secs() + 600),
        client_id: None,
        tenant_id: None,
        source: ExternalTokenSource::Env,
    };
    let fallback = fail_broker
        .refresh_via_command(Some(&still_valid), true)
        .await
        .unwrap();
    assert_eq!(fallback.access_token, "still-good");

    let during_cooldown = fail_broker
        .refresh_via_command(Some(&still_valid), true)
        .await
        .unwrap();
    assert_eq!(during_cooldown.access_token, "still-good");

    let expired = ResolvedExternalToken {
        expires_at_unix: Some(1),
        ..still_valid
    };
    assert!(fail_broker
        .refresh_via_command(Some(&expired), true)
        .await
        .is_err());
}
