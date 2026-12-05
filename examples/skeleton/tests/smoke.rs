use std::process::Command;

use axum::{
    body::Body,
    http::{header, HeaderValue, Request, StatusCode},
    Router,
};
use bitefoundry_mcp::{
    handle_json_line, run_io, validate_schema_additional_properties, McpHandler,
};
use bitefoundry_serve::{HardenedServeConfig, ServeOptions};
use bitefoundry_skeleton::{
    demo::DemoStore,
    server::{build_http_router, mcp_config, raw_http_router, DemoMcpHandler},
    tui::{HitTarget, TuiState},
};
use bitefoundry_sqlite::SqlitePool;
use http_body_util::BodyExt;
use ratatui::{
    backend::TestBackend,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    Terminal,
};
use serde_json::{json, Value};
use tower::ServiceExt;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_bitefoundry-skeleton"))
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

fn json_request(method: &str, uri: &str, token: Option<&str>, body: Value) -> Request<Body> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "127.0.0.1:8788")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

fn rpc(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
}

#[test]
fn cli_json_lists_gets_and_reports_structured_error() {
    let list_out = bin().args(["list", "--json"]).output().unwrap();
    assert!(list_out.status.success());
    let items: Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(items.as_array().unwrap().len(), 3);
    assert_eq!(items[0]["id"], 1);

    let get_out = bin().args(["get", "1", "--json"]).output().unwrap();
    assert!(get_out.status.success());
    let item: Value = serde_json::from_slice(&get_out.stdout).unwrap();
    assert_eq!(item["id"], 1);
    assert_eq!(item["title"], "Welcome to bitefoundry-kit");

    let missing_out = bin().args(["get", "999", "--json"]).output().unwrap();
    assert!(!missing_out.status.success());
    let err: Value = serde_json::from_slice(&missing_out.stdout).unwrap();
    assert_eq!(err["ok"], false);
    assert_eq!(err["error"]["code"], "command_error");
}

#[tokio::test]
async fn http_enforces_health_bearer_auth_and_csrf_guards() {
    let store = DemoStore::in_memory().unwrap();
    let (_addr, config) = HardenedServeConfig::from_options(&ServeOptions::loopback(8788)).unwrap();
    let token = config.auth.auth.token().unwrap().to_string();
    let app = build_http_router(store, &config);

    // 1. /health is exempt from auth.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .header(header::HOST, "127.0.0.1:8788")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 2. /api/items without Bearer token -> 401.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/items")
                .header(header::HOST, "127.0.0.1:8788")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 3. /api/items with Bearer token -> 200 with 3 items.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/items")
                .header(header::HOST, "127.0.0.1:8788")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed["items"].as_array().unwrap().len(), 3);

    // 4. POST /api/items creates item #4, then DELETE /api/items/4 removes it.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/items")
                .header(header::HOST, "127.0.0.1:8788")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"title":"Created","body":"via HTTP"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created: Value =
        serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let id = created["id"].as_i64().unwrap();

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(format!("/api/items/{id}"))
                .header(header::HOST, "127.0.0.1:8788")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 5. Foreign Host header (DNS rebinding) -> 403.
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .header(header::HOST, "evil.example:8788")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 6. Cross-site CSRF header / foreign Origin -> 403.
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/items")
                .header(header::HOST, "127.0.0.1:8788")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::ORIGIN, "https://evil.example")
                .header("sec-fetch-site", "cross-site")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn http_mcp_is_hardened_and_read_only_by_default() {
    let (_addr, config) = HardenedServeConfig::from_options(&ServeOptions::loopback(8788)).unwrap();
    let token = config.auth.auth.token().unwrap().to_string();
    let app = build_http_router(DemoStore::in_memory().unwrap(), &config);
    let mcp = |token: Option<&str>, message: Value| json_request("POST", "/mcp", token, message);

    let init = rpc("initialize", json!({ "protocolVersion": "2025-06-18" }));
    let (status, init) = send(&app, mcp(Some(&token), init)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(init["result"]["serverInfo"]["name"], "bitefoundry-skeleton");

    // The default HTTP MCP config is read-only: only the 2 read tools of 4 are listed.
    let (_, list) = send(&app, mcp(Some(&token), rpc("tools/list", json!({})))).await;
    assert_eq!(list["result"]["tools"].as_array().map(Vec::len), Some(2));
    let params = json!({ "name": "list_items", "arguments": {} });
    let (_, items) = send(&app, mcp(Some(&token), rpc("tools/call", params))).await;
    assert_eq!(items["result"]["isError"], false);
    assert_eq!(items["result"]["structuredContent"]["items"][2]["id"], 3);

    // harden_router guards /mcp exactly like the REST API.
    let (status, _) = send(&app, mcp(None, rpc("tools/list", json!({})))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let mut foreign = mcp(Some(&token), rpc("tools/list", json!({})));
    let evil = HeaderValue::from_static("https://evil.example");
    foreign.headers_mut().insert(header::ORIGIN, evil);
    assert_eq!(send(&app, foreign).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn storage_failures_return_generic_errors_over_http_and_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("demo.db");
    let store = DemoStore::open(&path).unwrap();
    // A real SQLite failure: a second connection drops the table under the store.
    let pool = SqlitePool::open(&path).unwrap();
    pool.write_conn().execute_batch("DROP TABLE items").unwrap();

    let app = raw_http_router(store.clone());
    let (fail, bad) = (StatusCode::INTERNAL_SERVER_ERROR, StatusCode::BAD_REQUEST);
    let (storage, empty) = ("internal storage error", "title must not be empty");
    let (title, blank) = (json!({ "title": "T" }), json!({ "title": " " }));
    for (method, uri, body, status, message) in [
        ("GET", "/api/items", Value::Null, fail, storage),
        ("GET", "/api/items/1", Value::Null, fail, storage),
        ("POST", "/api/items", title, fail, storage),
        ("DELETE", "/api/items/1", Value::Null, fail, storage),
        ("POST", "/api/items", blank, bad, empty),
    ] {
        let (got, body) = send(&app, json_request(method, uri, None, body)).await;
        assert_eq!(got, status, "{method} {uri}");
        assert_eq!(body["error"]["message"], message, "{method} {uri}");
        assert!(!body.to_string().contains("no such table"));
    }

    let (handler, rw) = (DemoMcpHandler::new(store), mcp_config(false));
    let internal = "internal error: internal storage error";
    let blank_title = "invalid params: 'title' must not be empty";
    let create = |title: &str| json!({ "title": title, "confirm": true });
    let delete = json!({ "id": 1, "confirm": true });
    for (name, arguments, text) in [
        ("list_items", json!({}), internal),
        ("get_item", json!({ "id": 1 }), internal),
        ("create_item", create("T"), internal),
        ("delete_item", delete, internal),
        ("create_item", create(" "), blank_title),
    ] {
        let params = json!({ "name": name, "arguments": arguments });
        let line = rpc("tools/call", params).to_string();
        let reply = handle_json_line(&line, &rw, &handler).await;
        let reply: Value = serde_json::from_str(&reply.unwrap()).unwrap();
        assert_eq!(reply["result"]["isError"], true, "{name}");
        assert_eq!(reply["result"]["content"][0]["text"], text, "{name}");
    }
}

#[tokio::test]
async fn mcp_enforces_read_only_and_literal_confirm_true() {
    let handler = DemoMcpHandler::new(DemoStore::in_memory().unwrap());
    for tool in handler.tools() {
        validate_schema_additional_properties(&tool.input_schema).unwrap();
    }

    // 1. Read-write mode exposes all 4 tools and requires literal confirm: true on writes.
    let rw_cfg = mcp_config(false);
    let list_resp: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            &rw_cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(list_resp["result"]["tools"].as_array().unwrap().len(), 4);

    let no_confirm: Value = serde_json::from_str(
        &handle_json_line(
            &json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "create_item", "arguments": { "title": "Nope" } }
            })
            .to_string(),
            &rw_cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(no_confirm["result"]["isError"], true);

    let created: Value = serde_json::from_str(
        &handle_json_line(
            &json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": { "name": "create_item", "arguments": { "title": "Added", "body": "MCP", "confirm": true } }
            })
            .to_string(),
            &rw_cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(created["result"]["isError"], false);
    let new_id = created["result"]["structuredContent"]["id"]
        .as_i64()
        .unwrap();

    let del_no_confirm: Value = serde_json::from_str(
        &handle_json_line(
            &json!({
                "jsonrpc": "2.0", "id": 4, "method": "tools/call",
                "params": { "name": "delete_item", "arguments": { "id": new_id, "confirm": false } }
            })
            .to_string(),
            &rw_cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(del_no_confirm["result"]["isError"], true);

    let deleted: Value = serde_json::from_str(
        &handle_json_line(
            &json!({
                "jsonrpc": "2.0", "id": 5, "method": "tools/call",
                "params": { "name": "delete_item", "arguments": { "id": new_id, "confirm": true } }
            })
            .to_string(),
            &rw_cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(deleted["result"]["isError"], false);
    assert_eq!(deleted["result"]["structuredContent"]["deleted"], new_id);

    // 2. --read-only hides both write tools and blocks them on tools/call.
    let ro_cfg = mcp_config(true);
    let ro_list: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/list"}"#,
            &ro_cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let ro_names: Vec<&str> = ro_list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(ro_names, vec!["list_items", "get_item"]);

    for blocked_tool in ["create_item", "delete_item"] {
        let resp: Value = serde_json::from_str(
            &handle_json_line(
                &json!({
                    "jsonrpc": "2.0", "id": 7, "method": "tools/call",
                    "params": { "name": blocked_tool, "arguments": { "id": 1, "title": "X", "confirm": true } }
                })
                .to_string(),
                &ro_cfg,
                &handler,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(resp["result"]["isError"], true);
    }

    // 3. Stdio framing via run_io works end-to-end.
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":10,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"list_items","arguments":{}}}"#,
        "\n"
    );
    let mut output = Vec::new();
    run_io(
        mcp_config(true),
        DemoMcpHandler::new(DemoStore::in_memory().unwrap()),
        tokio::io::BufReader::new(input.as_bytes()),
        &mut output,
    )
    .await
    .unwrap();
    let lines: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0]["result"]["serverInfo"]["name"],
        "bitefoundry-skeleton"
    );
    assert_eq!(
        lines[1]["result"]["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn tui_renders_frame_hitmap_toast_and_destructive_confirm() {
    let mut state = TuiState::new(DemoStore::in_memory().unwrap()).unwrap();
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();

    // 1. Initial render shows outer frame, items, toast, and populates HitMap.
    terminal.draw(|f| state.draw(f)).unwrap();
    let screen = buffer_text(&terminal);
    assert!(screen.contains("Skeleton"));
    assert!(screen.contains("Welcome to bitefoundry-kit"));
    assert!(screen.contains("Zero-auth demo store loaded"));
    assert_eq!(state.hits.hit(2, 1), Some(HitTarget::Item(0)));
    assert_eq!(state.hits.hit(2, 2), Some(HitTarget::Item(1)));

    // 2. Pressing 'd' opens destructive confirm modal.
    state.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(state.confirm.is_some());
    terminal.draw(|f| state.draw(f)).unwrap();
    let modal_screen = buffer_text(&terminal);
    assert!(modal_screen.contains("Delete item"));

    // 3. Enter is ignored by DestructiveUppercaseY; Shift+Y confirms and updates toast.
    state.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(state.confirm.is_some());
    assert_eq!(state.items.len(), 3);

    state.handle_key(KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT));
    assert!(state.confirm.is_none());
    assert_eq!(state.items.len(), 2);
    terminal.draw(|f| state.draw(f)).unwrap();
    let after_delete = buffer_text(&terminal);
    assert!(after_delete.contains("Deleted #1"));
}
