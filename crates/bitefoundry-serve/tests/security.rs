use axum::{
    body::{to_bytes, Body},
    http::{header, HeaderMap, Method, Request, StatusCode},
    routing::get,
    Json, Router,
};
use bitefoundry_serve::{
    bind_and_serve, harden_router, require_json_content_type, validate_bind_and_auth, ApiError,
    AuthConfig, ErrorEnvelope, HardenedServeConfig, RequestGuardConfig, ServeAuth,
    ServeConfigError, ServeOptions,
};
use serde_json::{json, Value};
use tower::ServiceExt;

fn demo_router() -> Router {
    Router::new()
        .route("/health", get(|| async { Json(json!({ "ok": true })) }))
        .route(
            "/v1/items",
            get(|| async { Json(json!({ "ok": true, "items": [1, 2, 3] })) }).post(
                |headers: HeaderMap| async move {
                    require_json_content_type(&headers)?;
                    Ok::<_, ApiError>(Json(json!({ "ok": true, "created": true })))
                },
            ),
        )
}

async fn json_body(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), 1024 * 64).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn router_from_opts(opts: &ServeOptions) -> (Router, ServeAuth) {
    let (_addr, cfg) = HardenedServeConfig::from_options(opts).unwrap();
    let auth = cfg.auth.auth.clone();
    (harden_router(demo_router(), &cfg), auth)
}

#[test]
fn startup_validation_enforces_loopback_and_token_invariants() {
    // Non-loopback without token rejected
    let err = validate_bind_and_auth(&ServeOptions {
        bind: "0.0.0.0".to_string(),
        port: 8788,
        ..ServeOptions::default()
    })
    .unwrap_err();
    assert!(matches!(
        err,
        ServeConfigError::NonLoopbackRequiresToken { .. }
    ));

    // Non-loopback with --allow-keyless rejected
    let err = validate_bind_and_auth(&ServeOptions {
        bind: "0.0.0.0".to_string(),
        port: 8788,
        allow_keyless: true,
        ..ServeOptions::default()
    })
    .unwrap_err();
    assert!(matches!(
        err,
        ServeConfigError::NonLoopbackKeylessForbidden { .. }
    ));

    // Loopback auto-generates 32-byte (64-hex-char) random token
    let (addr, auth) = validate_bind_and_auth(&ServeOptions::loopback(8788)).unwrap();
    assert!(addr.ip().is_loopback());
    match auth {
        ServeAuth::GeneratedToken(tok) => {
            assert_eq!(tok.len(), 64);
            assert!(tok.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        other => panic!("expected GeneratedToken, got {other:?}"),
    }
}

#[tokio::test]
async fn dns_rebinding_host_headers_are_rejected_and_loopback_hosts_allowed() {
    let opts = ServeOptions {
        token: Some("test-secret".to_string()),
        ..ServeOptions::loopback(8788)
    };
    let (app, _) = router_from_opts(&opts);

    for bad_host in [
        "evil.com",
        "evil.com:8788",
        "127.0.0.1.evil.com",
        "0.0.0.0:8788",
    ] {
        let req = Request::builder()
            .uri("/health")
            .header(header::HOST, bad_host)
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "host={bad_host}");
        let body: ErrorEnvelope = serde_json::from_value(json_body(resp).await).unwrap();
        assert!(!body.ok);
        assert_eq!(body.error.code, "forbidden_host");
    }

    // Duplicate Host headers must also be rejected
    let dup_req = Request::builder()
        .uri("/health")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::HOST, "evil.com")
        .body(Body::empty())
        .unwrap();
    let dup_resp = app.clone().oneshot(dup_req).await.unwrap();
    assert_eq!(dup_resp.status(), StatusCode::FORBIDDEN);

    for good_host in ["127.0.0.1:8788", "localhost:8788", "[::1]:8788"] {
        let req = Request::builder()
            .uri("/health")
            .header(header::HOST, good_host)
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "host={good_host}");
    }
}

#[tokio::test]
async fn foreign_host_status_is_configurable_to_421_misdirected_request() {
    let opts = ServeOptions {
        allow_keyless: true,
        foreign_host_status: StatusCode::MISDIRECTED_REQUEST,
        ..ServeOptions::loopback(8793)
    };
    let (app, _) = router_from_opts(&opts);

    let req = Request::builder()
        .uri("/health")
        .header(header::HOST, "rebind.attacker.test:8793")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::MISDIRECTED_REQUEST);
    let body: ErrorEnvelope = serde_json::from_value(json_body(resp).await).unwrap();
    assert!(!body.ok);
    assert_eq!(body.error.code, "forbidden_host");
}

#[tokio::test]
async fn cross_site_and_foreign_origin_requests_are_rejected_with_403() {
    let opts = ServeOptions {
        token: Some("tok-123".to_string()),
        allowed_origins: vec!["http://localhost:3000".to_string()],
        ..ServeOptions::loopback(8788)
    };
    let (app, _) = router_from_opts(&opts);

    // Sec-Fetch-Site: cross-site with no Origin -> 403
    let req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::AUTHORIZATION, "Bearer tok-123")
        .header("sec-fetch-site", "cross-site")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let body: ErrorEnvelope = serde_json::from_value(json_body(resp).await).unwrap();
    assert!(!body.ok);
    assert_eq!(body.error.code, "cross_site_forbidden");

    // Foreign Origin -> 403
    let req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::ORIGIN, "https://evil.com")
        .header(header::AUTHORIZATION, "Bearer tok-123")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let body: ErrorEnvelope = serde_json::from_value(json_body(resp).await).unwrap();
    assert!(!body.ok);
    assert_eq!(body.error.code, "forbidden_origin");

    // Foreign Origin on CORS preflight OPTIONS -> 403 (rejected before CORS layer)
    let req = Request::builder()
        .method(Method::OPTIONS)
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::ORIGIN, "https://evil.com")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(resp
        .headers()
        .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .is_none());

    // Explicitly allowed Origin WITH Sec-Fetch-Site: cross-site -> passes with exact ACAO header
    let req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::ORIGIN, "http://localhost:3000")
        .header("sec-fetch-site", "cross-site")
        .header(header::AUTHORIZATION, "Bearer tok-123")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("http://localhost:3000")
    );

    // Allowed Origin preflight OPTIONS succeeds without token and never returns '*'
    let req = Request::builder()
        .method(Method::OPTIONS)
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::ORIGIN, "http://localhost:3000")
        .header("sec-fetch-site", "cross-site")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("http://localhost:3000")
    );
}

#[tokio::test]
async fn bearer_auth_x_api_key_and_exemptions_work_as_specified() {
    let opts = ServeOptions {
        token: Some("s3cr3t-value".to_string()),
        accept_x_api_key: false,
        ..ServeOptions::loopback(8788)
    };
    let (app, _) = router_from_opts(&opts);

    // Missing token -> 401 JSON ApiError
    let req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let body: ErrorEnvelope = serde_json::from_value(json_body(resp).await).unwrap();
    assert!(!body.ok);
    assert_eq!(body.error.code, "unauthorized");

    // Wrong token -> 401
    let req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::AUTHORIZATION, "Bearer wrong-value")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // x-api-key rejected when accept_x_api_key == false
    let req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header("x-api-key", "s3cr3t-value")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Valid Bearer -> 200
    let req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::AUTHORIZATION, "Bearer s3cr3t-value")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // /health exempt from auth
    let req = Request::builder()
        .uri("/health")
        .header(header::HOST, "127.0.0.1:8788")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // OPTIONS exempt from auth
    let req = Request::builder()
        .method(Method::OPTIONS)
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_ne!(resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn x_api_key_is_accepted_when_enabled() {
    let opts = ServeOptions {
        token: Some("api-key-999".to_string()),
        accept_x_api_key: true,
        ..ServeOptions::loopback(8788)
    };
    let (app, _) = router_from_opts(&opts);

    let req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header("x-api-key", "api-key-999")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let bad_req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header("x-api-key", "wrong")
        .body(Body::empty())
        .unwrap();
    let bad_resp = app.oneshot(bad_req).await.unwrap();
    assert_eq!(bad_resp.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn custom_exempt_paths_and_json_content_type_enforcement() {
    let cfg = HardenedServeConfig::new(
        RequestGuardConfig::default(),
        AuthConfig::new(ServeAuth::Token("secret".to_string()))
            .with_exempt_paths(["/health", "/v1/items"]),
    );
    let app = harden_router(demo_router(), &cfg);

    // POST with text/plain rejected with 415 structured JSON error
    let req = Request::builder()
        .method(Method::POST)
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from("{}"))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let body: ErrorEnvelope = serde_json::from_value(json_body(resp).await).unwrap();
    assert!(!body.ok);
    assert_eq!(body.error.code, "unsupported_media_type");

    // POST with application/json passes
    let req = Request::builder()
        .method(Method::POST)
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::from("{}"))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn bind_and_serve_binds_ephemeral_loopback_port_and_shuts_down_gracefully() {
    let opts = ServeOptions::loopback(0);
    let server = bind_and_serve(demo_router(), &opts).await.unwrap();
    assert!(server.local_addr().ip().is_loopback());
    assert_ne!(server.local_addr().port(), 0);
    assert!(server.auth().is_generated());
    assert_eq!(server.auth().token().unwrap().len(), 64);

    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let handle = tokio::spawn(async move {
        server
            .serve_with_shutdown(async move {
                let _ = rx.await;
            })
            .await
    });

    let _ = tx.send(());
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn non_loopback_with_token_allows_external_host_and_keyless_loopback_skips_auth() {
    // Non-loopback server with explicit token allows external Host header, still requires token
    let opts = ServeOptions {
        bind: "0.0.0.0".to_string(),
        port: 8788,
        token: Some("lan-token".to_string()),
        ..ServeOptions::default()
    };
    let (app, _) = router_from_opts(&opts);

    let req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "my-server.lan:8788")
        .header(header::AUTHORIZATION, "Bearer lan-token")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Keyless loopback skips auth on protected routes, still enforces Host & Origin guards
    let keyless_opts = ServeOptions {
        allow_keyless: true,
        ..ServeOptions::loopback(8788)
    };
    let (keyless_app, auth) = router_from_opts(&keyless_opts);
    assert!(auth.is_keyless());

    let ok_req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        keyless_app.clone().oneshot(ok_req).await.unwrap().status(),
        StatusCode::OK
    );

    let rebind_req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "evil.com:8788")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        keyless_app.oneshot(rebind_req).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn allowed_origin_receives_cors_header_on_401_and_duplicate_origin_is_rejected() {
    let opts = ServeOptions {
        token: Some("tok-123".to_string()),
        allowed_origins: vec!["http://localhost:5173".to_string()],
        ..ServeOptions::loopback(8788)
    };
    let (app, _) = router_from_opts(&opts);

    // Allowed origin with missing token gets 401 + exact ACAO header
    let req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::ORIGIN, "http://localhost:5173")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        resp.headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("http://localhost:5173")
    );

    // Duplicate Origin headers rejected with 403
    let dup_req = Request::builder()
        .uri("/v1/items")
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::ORIGIN, "http://localhost:5173")
        .header(header::ORIGIN, "https://evil.com")
        .header(header::AUTHORIZATION, "Bearer tok-123")
        .body(Body::empty())
        .unwrap();
    let dup_resp = app.oneshot(dup_req).await.unwrap();
    assert_eq!(dup_resp.status(), StatusCode::FORBIDDEN);
}
