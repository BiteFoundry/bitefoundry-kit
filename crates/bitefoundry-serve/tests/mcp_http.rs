#![cfg(feature = "mcp")]

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use axum::{
    body::{to_bytes, Body},
    http::{header, request::Builder, HeaderMap, Method, Request, StatusCode},
    Router,
};
use bitefoundry_mcp::{
    BoxFuture, LazyMcpHandler, McpError, McpHandler, McpServerConfig, McpToolDef, ToolCallOutput,
    INVALID_PARAMS, INVALID_REQUEST, METHOD_NOT_FOUND, PARSE_ERROR,
};
use bitefoundry_serve::{
    default_http_mcp_config, harden_router, mcp_router, HardenedServeConfig, ServeOptions,
};
use serde_json::{json, Value};
use tower::ServiceExt;

const VERSION: &str = "mcp-protocol-version";

struct Tools(Vec<McpToolDef>);

impl McpHandler for Tools {
    fn tools(&self) -> &[McpToolDef] {
        &self.0
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolCallOutput, McpError>> {
        Box::pin(async move {
            match name {
                "fail" => Ok(ToolCallOutput::error("boom")),
                _ => Ok(ToolCallOutput::text(args.to_string())),
            }
        })
    }
}

fn tool_defs() -> Vec<McpToolDef> {
    let schema = json!({ "type": "object", "additionalProperties": true });
    vec![
        McpToolDef::read_only("echo", "Echo arguments", schema.clone()),
        McpToolDef::read_only("fail", "Always fails", schema.clone()),
        McpToolDef::write("delete_item", "Delete an item", schema),
    ]
}

fn app_with(config: McpServerConfig) -> Router {
    mcp_router(config, Arc::new(Tools(tool_defs())))
}

fn app() -> Router {
    app_with(default_http_mcp_config("test-server", "1.2.3"))
}

fn post() -> Builder {
    Request::post("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream")
}

fn body(value: Value) -> Body {
    Body::from(value.to_string())
}

/// Sends one request and returns status, headers and the body (JSON, text, or `null` if empty).
async fn call(router: &Router, request: Request<Body>) -> (StatusCode, HeaderMap, Value) {
    let response = router.clone().oneshot(request).await.unwrap();
    let (parts, response_body) = response.into_parts();
    let bytes = to_bytes(response_body, usize::MAX).await.unwrap();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (parts.status, parts.headers, body)
}

async fn rpc(
    router: &Router,
    version: Option<&str>,
    message: Value,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = post();
    if let Some(version) = version {
        builder = builder.header(VERSION, version);
    }
    call(router, builder.body(body(message)).unwrap()).await
}

fn version_of(headers: &HeaderMap) -> Option<&str> {
    headers.get(VERSION).map(|v| v.to_str().unwrap())
}

#[tokio::test]
async fn initialize_negotiates_streamable_versions_and_echoes_header() {
    let app = app();
    for (requested, expected) in [
        ("2025-03-26", "2025-03-26"),
        ("2025-06-18", "2025-06-18"),
        ("2024-11-05", "2025-06-18"),
    ] {
        let message = json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": requested, "capabilities": {},
                        "clientInfo": { "name": "t", "version": "1" } }
        });
        let (status, headers, body) = rpc(&app, None, message).await;
        assert_eq!(status, StatusCode::OK, "{requested}");
        assert_eq!(version_of(&headers), Some(expected), "{requested}");
        assert_eq!(body["result"]["protocolVersion"], expected);
        assert_eq!(body["result"]["serverInfo"]["name"], "test-server");
    }
}

#[tokio::test]
async fn notifications_and_client_responses_get_202_without_body() {
    let app = app();
    for message in [
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        json!({ "jsonrpc": "2.0", "id": 7, "result": {} }),
        json!({ "jsonrpc": "2.0", "id": "srv-1", "error": { "code": -1, "message": "no" } }),
    ] {
        let (status, headers, body) = rpc(&app, Some("2025-06-18"), message.clone()).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{message}");
        assert_eq!(body, Value::Null, "{message}");
        assert!(headers.get(VERSION).is_none());
    }
}

#[tokio::test]
async fn request_ids_and_envelopes_are_validated() {
    let app = app();
    let (status, _, body) = rpc(
        &app,
        None,
        json!({ "jsonrpc": "2.0", "id": "a", "method": "ping" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "jsonrpc": "2.0", "id": "a", "result": {} }));

    // A `notifications/*` method WITH an id is a request on HTTP, not a silent notification.
    let message = json!({ "jsonrpc": "2.0", "id": 5, "method": "notifications/ping" });
    let (status, _, body) = rpc(&app, None, message).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], 5);
    assert_eq!(body["error"]["code"], METHOD_NOT_FOUND);

    for id in [Value::Null, json!(true), json!(1.5), json!([1]), json!({})] {
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": "ping" });
        let (status, _, body) = rpc(&app, None, message).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "id {id}");
        assert_eq!(body["error"]["code"], INVALID_REQUEST, "id {id}");
        assert_eq!(body["id"], Value::Null);
    }

    for message in [
        json!({ "jsonrpc": "1.0", "id": 9, "method": "ping" }),
        json!({ "jsonrpc": "2.0", "id": 9 }),
        json!({ "jsonrpc": "2.0", "id": 9, "method": 3 }),
        json!(42),
    ] {
        let (status, _, body) = rpc(&app, None, message.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{message}");
        assert_eq!(body["error"]["code"], INVALID_REQUEST, "{message}");
    }

    for raw in ["", "  \n", "{not json"] {
        let (status, headers, body) = call(&app, post().body(Body::from(raw)).unwrap()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{raw:?}");
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert_eq!(body["error"]["code"], PARSE_ERROR, "{raw:?}");
    }
}

#[tokio::test]
async fn method_and_tool_errors_stay_in_200_jsonrpc_responses() {
    let app = app();
    let (status, headers, body) = rpc(
        &app,
        None,
        json!({ "jsonrpc": "2.0", "id": 1, "method": "nope/unknown" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        version_of(&headers),
        Some("2025-03-26"),
        "omitted header defaults to 2025-03-26"
    );
    assert_eq!(body["error"]["code"], METHOD_NOT_FOUND);

    let message = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {} });
    let (status, _, body) = rpc(&app, Some("2025-06-18"), message).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["error"]["code"], INVALID_PARAMS);

    let message = json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                          "params": { "name": "fail", "arguments": {} } });
    let (status, headers, body) = rpc(&app, Some("2025-06-18"), message).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(version_of(&headers), Some("2025-06-18"));
    assert_eq!(body["result"]["isError"], true);
    assert_eq!(body["result"]["content"][0]["text"], "boom");
}

#[tokio::test]
async fn batches_follow_protocol_version() {
    let app = app();
    let notification = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    let client_response = json!({ "jsonrpc": "2.0", "id": 99, "result": {} });

    let (status, _, body) = rpc(&app, None, json!([notification, client_response])).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, Value::Null);

    let batch = json!([
        { "jsonrpc": "2.0", "id": 1, "method": "ping" },
        notification,
        { "jsonrpc": "2.0", "id": "two", "method": "tools/list" },
        { "jsonrpc": "2.0", "id": 3 },
        { "jsonrpc": "1.0", "id": 4, "method": "ping" },
        { "jsonrpc": "2.0", "id": null, "method": "ping" },
        client_response,
    ]);
    for version in [None, Some("2025-03-26")] {
        let (status, headers, body) = rpc(&app, version, batch.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(version_of(&headers), Some("2025-03-26"));
        let replies = body.as_array().unwrap();
        let ids: Vec<_> = replies.iter().map(|r| r["id"].clone()).collect();
        assert_eq!(
            ids,
            vec![json!(1), json!("two"), json!(3), json!(4), Value::Null]
        );
        assert_eq!(replies[0]["result"], json!({}));
        assert!(replies[1]["result"]["tools"].is_array());
        for reply in &replies[2..] {
            assert_eq!(reply["error"]["code"], INVALID_REQUEST);
        }
    }

    let ping = json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }]);
    let (status, _, body) = rpc(&app, Some("2025-06-18"), ping).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], INVALID_REQUEST);

    let (status, _, body) = rpc(&app, None, json!([])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"]["code"], INVALID_REQUEST);
}

#[tokio::test]
async fn accept_header_uses_most_specific_json_range() {
    let app = app();
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
    let cases: [(&[&str], StatusCode); 9] = [
        (&["application/json, text/event-stream"], StatusCode::OK),
        (
            &["application/json;q=0, */*;q=1"],
            StatusCode::NOT_ACCEPTABLE,
        ),
        (&["text/event-stream"], StatusCode::NOT_ACCEPTABLE),
        (&[], StatusCode::OK),
        (&["application/*;q=0.5"], StatusCode::OK),
        (&["*/*"], StatusCode::OK),
        (&["Application/JSON; Q=0.1"], StatusCode::OK),
        (&["text/event-stream", "application/json"], StatusCode::OK),
        (&["application/json;q=0", "*/*"], StatusCode::NOT_ACCEPTABLE),
    ];
    for (accepts, expected) in cases {
        let mut builder = Request::post("/mcp").header(header::CONTENT_TYPE, "application/json");
        for accept in accepts {
            builder = builder.header(header::ACCEPT, *accept);
        }
        let (status, _, _) = call(&app, builder.body(body(ping.clone())).unwrap()).await;
        assert_eq!(status, expected, "Accept {accepts:?}");
    }
}

#[tokio::test]
async fn content_type_and_body_cap_are_enforced() {
    let app = app();
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string();
    let request = Request::post("/mcp")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(ping.clone()))
        .unwrap();
    assert_eq!(
        call(&app, request).await.0,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    let request = Request::post("/mcp")
        .body(Body::from(ping.clone()))
        .unwrap();
    assert_eq!(
        call(&app, request).await.0,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );

    let cap = 128;
    let app = app_with(default_http_mcp_config("t", "1").with_max_line_bytes(cap));
    let exact = format!("{ping:<cap$}");
    assert_eq!(exact.len(), cap);
    let (status, _, body) = call(&app, post().body(Body::from(exact)).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"], json!({}));
    let over = format!("{ping:<width$}", width = cap + 1);
    let (status, _, _) = call(&app, post().body(Body::from(over)).unwrap()).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn protocol_version_header_is_checked_on_every_method() {
    let app = app();
    for method in [Method::POST, Method::GET, Method::DELETE] {
        for bad in ["2024-11-05", "bogus"] {
            let request = post().method(method.clone()).header(VERSION, bad);
            let request =
                request.body(body(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })));
            let (status, _, _) = call(&app, request.unwrap()).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {bad}");
        }
    }
    for method in [Method::GET, Method::DELETE] {
        for version in [Some("2025-06-18"), Some("2025-03-26"), None] {
            let mut builder = Request::builder().method(method.clone()).uri("/mcp");
            if let Some(version) = version {
                builder = builder.header(VERSION, version);
            }
            let (status, headers, _) = call(&app, builder.body(Body::empty()).unwrap()).await;
            assert_eq!(
                status,
                StatusCode::METHOD_NOT_ALLOWED,
                "{method} {version:?}"
            );
            assert_eq!(headers[header::ALLOW], "POST");
        }
    }
}

fn tool_names(body: &Value) -> Vec<&str> {
    let tools = body["result"]["tools"].as_array().unwrap();
    tools.iter().map(|t| t["name"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn default_config_is_read_only_and_writes_are_opt_in() {
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let delete = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                         "params": { "name": "delete_item", "arguments": { "id": "x" } } });

    let app = app();
    let (_, _, body) = rpc(&app, None, list.clone()).await;
    assert_eq!(tool_names(&body), ["echo", "fail"]);
    let (status, _, body) = rpc(&app, None, delete.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["result"]["isError"], true);

    let app = app_with(default_http_mcp_config("t", "1").with_read_only(false));
    let (_, _, body) = rpc(&app, None, list).await;
    assert_eq!(tool_names(&body), ["echo", "fail", "delete_item"]);
    let (_, _, body) = rpc(&app, None, delete).await;
    assert_eq!(body["result"]["isError"], false);
    assert_eq!(body["result"]["content"][0]["text"], r#"{"id":"x"}"#);
}

#[tokio::test]
async fn blocked_http_write_names_mcp_allow_write_not_stdio_flag() {
    let delete = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                         "params": { "name": "delete_item", "arguments": { "id": "x" } } });
    for config in [
        default_http_mcp_config("t", "1"),
        McpServerConfig::new("t", "1").with_read_only(true),
    ] {
        let (status, _, body) = rpc(&app_with(config), None, delete.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["isError"], true);
        let text = body["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            text.starts_with("tool 'delete_item' is blocked: "),
            "{text}"
        );
        assert!(text.contains("read-only"), "{text}");
        assert!(text.contains("--mcp-allow-write"), "{text}");
        assert!(!text.contains("--read-only"), "{text}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn concurrent_first_calls_initialize_lazy_handler_once() {
    let inits = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&inits);
    let handler = LazyMcpHandler::new_async(tool_defs(), move || {
        let counter = Arc::clone(&counter);
        async move {
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            Ok(Tools(tool_defs()))
        }
    });
    let app = mcp_router(default_http_mcp_config("t", "1"), Arc::new(handler));

    let mut tasks = Vec::new();
    for id in 0..8 {
        let app = app.clone();
        tasks.push(tokio::spawn(async move {
            let message = json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
                                  "params": { "name": "echo", "arguments": { "n": id } } });
            rpc(&app, None, message).await
        }));
    }
    for task in tasks {
        let (status, _, body) = task.await.unwrap();
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["result"]["isError"], false);
    }
    assert_eq!(inits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn harden_router_guards_mcp_endpoint() {
    let opts = ServeOptions {
        token: Some("s3cret".to_string()),
        allowed_origins: vec!["http://localhost:3000".to_string()],
        accept_x_api_key: true,
        ..ServeOptions::loopback(8788)
    };
    let (_, config) = HardenedServeConfig::from_options(&opts).unwrap();
    let app = harden_router(app(), &config);
    let ping = || body(json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }));

    let (status, _, _) = call(&app, post().body(ping()).unwrap()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let request = post()
        .header(header::AUTHORIZATION, "Bearer s3cret")
        .header(header::ORIGIN, "https://evil.example")
        .body(ping());
    assert_eq!(call(&app, request.unwrap()).await.0, StatusCode::FORBIDDEN);

    let request = post()
        .header(header::AUTHORIZATION, "Bearer s3cret")
        .body(ping());
    assert_eq!(call(&app, request.unwrap()).await.0, StatusCode::OK);
    let request = post().header("x-api-key", "s3cret").body(ping());
    assert_eq!(call(&app, request.unwrap()).await.0, StatusCode::OK);

    let preflight = Request::builder()
        .method(Method::OPTIONS)
        .uri("/mcp")
        .header(header::ORIGIN, "http://localhost:3000")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .header(
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            "content-type,authorization,accept,mcp-protocol-version,mcp-session-id",
        )
        .body(Body::empty())
        .unwrap();
    let (status, headers, _) = call(&app, preflight).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "http://localhost:3000"
    );
    let allowed = headers[header::ACCESS_CONTROL_ALLOW_HEADERS]
        .to_str()
        .unwrap();
    for name in ["accept", "mcp-protocol-version", "mcp-session-id"] {
        assert!(allowed.contains(name), "{name} missing from {allowed}");
    }

    let request = post()
        .header(header::AUTHORIZATION, "Bearer s3cret")
        .header(header::ORIGIN, "http://localhost:3000")
        .header(VERSION, "2025-06-18")
        .body(ping());
    let (status, headers, _) = call(&app, request.unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(version_of(&headers), Some("2025-06-18"));
    assert_eq!(
        headers[header::ACCESS_CONTROL_EXPOSE_HEADERS],
        "mcp-protocol-version"
    );
}
