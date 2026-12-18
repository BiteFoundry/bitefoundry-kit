use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use bitefoundry_mcp::{
    dispatch_request, dispatch_request_with_read_only_message, handle_json_line, run_io,
    tool_catalog, truncate_output_chars, validate_schema_additional_properties, Args, BoxFuture,
    LazyMcpHandler, McpError, McpHandler, McpServerConfig, McpToolDef, ReadOnlyPolicy,
    ToolAnnotations, ToolCallOutput, ToolCallResponse, ToolImage, INVALID_PARAMS, INVALID_REQUEST,
    LATEST_PROTOCOL_VERSION, MAX_RPC_LINE_BYTES, METHOD_NOT_FOUND, PARSE_ERROR,
    STREAMABLE_HTTP_PROTOCOL_VERSIONS,
};
use serde_json::{json, Value};
use tokio::io::BufReader;

fn sample_tools() -> Vec<McpToolDef> {
    vec![
        McpToolDef::read_only(
            "get_item",
            "Read an item by ID",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
        )
        .with_annotations(
            ToolAnnotations::read_only()
                .with_title("Get Item")
                .with_open_world(true),
        ),
        McpToolDef::read_only(
            "get_cjk",
            "Return long CJK + emoji payload",
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        ),
        McpToolDef::write(
            "create_item",
            "Create a new item",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "body": { "type": "string" }
                },
                "required": ["title", "body"],
                "additionalProperties": false
            }),
        ),
        McpToolDef::destructive(
            "delete_item",
            "Permanently delete an item",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "confirm": { "type": "boolean" }
                },
                "required": ["id", "confirm"],
                "additionalProperties": false
            }),
        ),
    ]
}

struct DemoHandler {
    tools: Vec<McpToolDef>,
    calls: Arc<AtomicUsize>,
}

impl DemoHandler {
    fn new(calls: Arc<AtomicUsize>) -> Self {
        Self {
            tools: sample_tools(),
            calls,
        }
    }
}

impl McpHandler for DemoHandler {
    fn tools(&self) -> &[McpToolDef] {
        &self.tools
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolCallOutput, McpError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let parsed = Args::new(&args)?;
            match name {
                "get_item" => {
                    parsed.reject_unknown(&["id", "limit"])?;
                    let id = parsed.required_str("id")?;
                    let limit = parsed.bounded_usize("limit", 10, 1, 100)?;
                    match id.as_str() {
                        "structured-items" | "text-items" => {
                            let payload = json!({
                                "items": vec!["한🚀\"\n".repeat(20); 100],
                                "rankings": vec![0; 101],
                            });
                            if id == "structured-items" {
                                ToolCallOutput::json_structured(&payload)
                            } else {
                                ToolCallOutput::json(&payload)
                            }
                        }
                        "long-string" => {
                            ToolCallOutput::json_structured(&json!({ "name": "한🚀".repeat(100) }))
                        }
                        "structured-markdown" | "text-markdown" => {
                            let payload = json!({
                                "title": "Workspace notes",
                                "markdown": "한🚀\"\n".repeat(200),
                                "comments": vec![0; 120],
                                "links": vec![1; 120],
                            });
                            if id == "structured-markdown" {
                                ToolCallOutput::json_structured(&payload)
                            } else {
                                ToolCallOutput::json(&payload)
                            }
                        }
                        "not-found" => Err(McpError::coded("not_found", "X missing")),
                        "internal-error" => Err(McpError::internal("backend failed")),
                        _ => ToolCallOutput::json_structured(&json!({
                            "id": id,
                            "limit": limit,
                            "status": "ok"
                        })),
                    }
                }
                "get_cjk" => Ok(ToolCallOutput::text("한글테스트🚀✨가나다라마바사")),
                "create_item" => {
                    parsed.reject_unknown(&["title", "body"])?;
                    let title = parsed.required_str("title")?;
                    let body = parsed.required_text("body")?;
                    ToolCallOutput::json(&json!({ "created": title, "body": body }))
                }
                "delete_item" => {
                    parsed.reject_unknown(&["id", "confirm"])?;
                    let id = parsed.required_str("id")?;
                    parsed.required_true("confirm")?;
                    ToolCallOutput::json(&json!({ "deleted": id }))
                }
                other => Err(McpError::unknown_tool(other)),
            }
        })
    }
}

#[tokio::test]
async fn initialize_negotiates_versions_and_includes_instructions() {
    let handler = DemoHandler::new(Arc::new(AtomicUsize::new(0)));
    let cfg = McpServerConfig::new("demo-mcp", "0.1.0")
        .with_instructions("Use confirm: true for delete_item.");

    let resp_old = handle_json_line(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        &cfg,
        &handler,
    )
    .await
    .unwrap();
    let v_old: Value = serde_json::from_str(&resp_old).unwrap();
    assert_eq!(v_old["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(v_old["result"]["serverInfo"]["name"], "demo-mcp");
    assert_eq!(
        v_old["result"]["instructions"],
        "Use confirm: true for delete_item."
    );

    let resp_mid = handle_json_line(
        r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
        &cfg,
        &handler,
    )
    .await
    .unwrap();
    let v_mid: Value = serde_json::from_str(&resp_mid).unwrap();
    assert_eq!(v_mid["result"]["protocolVersion"], "2025-03-26");

    let resp_unknown = handle_json_line(
        r#"{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#,
        &cfg,
        &handler,
    )
    .await
    .unwrap();
    let v_unknown: Value = serde_json::from_str(&resp_unknown).unwrap();
    assert_eq!(
        v_unknown["result"]["protocolVersion"],
        LATEST_PROTOCOL_VERSION
    );

    let resp_ping = handle_json_line(
        r#"{"jsonrpc":"2.0","id":4,"method":"ping"}"#,
        &cfg,
        &handler,
    )
    .await
    .unwrap();
    let v_ping: Value = serde_json::from_str(&resp_ping).unwrap();
    assert_eq!(v_ping["result"], json!({}));

    assert!(handle_json_line(
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        &cfg,
        &handler,
    )
    .await
    .is_none());
}

#[tokio::test]
async fn lazy_handler_defers_backend_init_until_first_permitted_tool_call() {
    let init_count = Arc::new(AtomicUsize::new(0));
    let call_count = Arc::new(AtomicUsize::new(0));

    let init_counter = Arc::clone(&init_count);
    let call_counter = Arc::clone(&call_count);
    let lazy = LazyMcpHandler::new_async(sample_tools(), move || {
        let init_counter = Arc::clone(&init_counter);
        let call_counter = Arc::clone(&call_counter);
        async move {
            init_counter.fetch_add(1, Ordering::SeqCst);
            Ok(DemoHandler::new(call_counter))
        }
    });

    let cfg = McpServerConfig::new("demo-mcp", "0.1.0");

    // Protocol methods must never trigger initialization.
    let _ = handle_json_line(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        &cfg,
        &lazy,
    )
    .await
    .unwrap();
    let _ = handle_json_line(r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#, &cfg, &lazy)
        .await
        .unwrap();
    let _ = handle_json_line(
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
        &cfg,
        &lazy,
    )
    .await
    .unwrap();

    // Blocked destructive call (missing confirm) and unknown tool must also NOT trigger init.
    let _ = handle_json_line(
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"delete_item","arguments":{"id":"1"}}}"#,
        &cfg,
        &lazy,
    )
    .await
    .unwrap();
    let _ = handle_json_line(
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"no_such_tool","arguments":{}}}"#,
        &cfg,
        &lazy,
    )
    .await
    .unwrap();

    assert_eq!(init_count.load(Ordering::SeqCst), 0);
    assert!(!lazy.is_initialized());

    // First permitted tool call triggers init exactly once.
    let resp1 = handle_json_line(
        r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"get_item","arguments":{"id":"42"}}}"#,
        &cfg,
        &lazy,
    )
    .await
    .unwrap();
    let v1: Value = serde_json::from_str(&resp1).unwrap();
    assert_eq!(v1["result"]["isError"], false);
    assert_eq!(v1["result"]["structuredContent"]["id"], "42");
    assert_eq!(init_count.load(Ordering::SeqCst), 1);
    assert!(lazy.is_initialized());

    // Second call reuses the already initialized handler.
    let _ = handle_json_line(
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"get_item","arguments":{"id":"99"}}}"#,
        &cfg,
        &lazy,
    )
    .await
    .unwrap();
    assert_eq!(init_count.load(Ordering::SeqCst), 1);
    assert_eq!(call_count.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn read_only_policies_both_hide_and_reject_on_call() {
    let calls = Arc::new(AtomicUsize::new(0));
    let handler = DemoHandler::new(Arc::clone(&calls));

    // Policy 1: HideFromListAndReject
    let cfg_hide = McpServerConfig::new("demo-mcp", "0.1.0")
        .with_read_only(true)
        .with_read_only_policy(ReadOnlyPolicy::HideFromListAndReject);

    let list_hide: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
            &cfg_hide,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let names_hide: Vec<&str> = list_hide["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names_hide, vec!["get_item", "get_cjk"]);

    let blocked_hide: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"create_item","arguments":{"title":"t","body":"b"}}}"#,
            &cfg_hide,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(blocked_hide["result"]["isError"], true);
    assert!(blocked_hide["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("--read-only"));

    // Policy 2: RejectOnCall
    let cfg_reject = McpServerConfig::new("demo-mcp", "0.1.0")
        .with_read_only(true)
        .with_read_only_policy(ReadOnlyPolicy::RejectOnCall);

    let list_reject: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
            &cfg_reject,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(list_reject["result"]["tools"].as_array().unwrap().len(), 4);

    let blocked_reject: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"delete_item","arguments":{"id":"1","confirm":true}}}"#,
            &cfg_reject,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(blocked_reject["result"]["isError"], true);
    assert!(blocked_reject["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("--read-only"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn confirm_gate_requires_literal_boolean_true() {
    let calls = Arc::new(AtomicUsize::new(0));
    let handler = DemoHandler::new(Arc::clone(&calls));
    let cfg = McpServerConfig::new("demo-mcp", "0.1.0");

    for bad_args in [
        json!({ "id": "1" }),
        json!({ "id": "1", "confirm": false }),
        json!({ "id": "1", "confirm": "true" }),
        json!({ "id": "1", "confirm": 1 }),
        json!({ "id": "1", "confirm": null }),
    ] {
        let line = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": { "name": "delete_item", "arguments": bad_args }
        })
        .to_string();
        let resp: Value =
            serde_json::from_str(&handle_json_line(&line, &cfg, &handler).await.unwrap()).unwrap();
        assert_eq!(resp["result"]["isError"], true);
        assert!(resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("confirm"));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let ok_resp: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"delete_item","arguments":{"id":"item-7","confirm":true}}}"#,
            &cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(ok_resp["result"]["isError"], false);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn truncates_utf8_cjk_and_emoji_output_safely() {
    let handler = DemoHandler::new(Arc::new(AtomicUsize::new(0)));
    let cfg = McpServerConfig::new("demo-mcp", "0.1.0").with_max_output_chars(6);

    let resp: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_cjk","arguments":{}}}"#,
            &cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();

    let text = resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("한글테스트🚀"));
    assert!(text.contains("truncated 8 chars"));

    assert_eq!(truncate_output_chars("abc", 10), "abc");
    assert_eq!(truncate_output_chars("한글", 0), "");
}

#[tokio::test]
async fn truncates_largest_json_array_and_preserves_structured_content_presence() {
    for (id, had_structured) in [("structured-items", true), ("text-items", false)] {
        let response = call_demo_tool("get_item", json!({ "id": id }), 2_000).await;
        let result = &response["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.chars().count() <= 2_000);
        let payload: Value = serde_json::from_str(text).unwrap();
        let kept = payload["items"].as_array().unwrap();
        assert!(!kept.is_empty());
        assert!(kept.len() < 100);
        assert_eq!(payload["truncated"]["omitted_items"], 100 - kept.len());
        assert_eq!(
            payload["truncated"]["hint"],
            "narrow the request or raise --max-output-chars"
        );
        let mut untrimmed = payload.clone();
        let omitted = 99 - kept.len();
        untrimmed["items"]
            .as_array_mut()
            .unwrap()
            .push(kept[0].clone());
        untrimmed["truncated"]["omitted_items"] = json!(omitted);
        assert!(untrimmed.to_string().chars().count() > 2_000);
        assert_eq!(payload["rankings"], json!(vec![0; 101]));
        assert_eq!(
            result.get("structuredContent"),
            had_structured.then_some(&payload)
        );
    }
}

#[tokio::test]
async fn truncates_string_heavy_json_at_serialized_character_limit() {
    let original = "한🚀\"\n".repeat(200);
    for (id, had_structured) in [("structured-markdown", true), ("text-markdown", false)] {
        let response = call_demo_tool("get_item", json!({ "id": id }), 400).await;
        let result = &response["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.chars().count() <= 400);
        let payload: Value = serde_json::from_str(text).unwrap();
        let kept = payload["markdown"].as_str().unwrap();
        assert!(!kept.is_empty() && original.starts_with(kept));
        assert_eq!(payload["title"], "Workspace notes");
        assert_eq!(payload["comments"], json!([]));
        assert_eq!(payload["links"], json!([]));
        assert_eq!(
            payload["truncated"]["omitted_chars"],
            original.chars().count() - kept.chars().count()
        );
        assert_eq!(
            result.get("structuredContent"),
            had_structured.then_some(&payload)
        );
    }
}

#[tokio::test]
async fn falls_back_to_a_valid_json_omission_marker_when_fields_cannot_fit() {
    let response = call_demo_tool("get_item", json!({ "id": "long-string" }), 32).await;
    let result = &response["result"];
    let full = json!({ "name": "한🚀".repeat(100) }).to_string();
    let payload = json!({
        "truncated": {
            "omitted_chars": full.chars().count(),
            "hint": "narrow the request or raise --max-output-chars",
        }
    });
    assert_eq!(result["content"][0]["text"], payload.to_string());
    assert_eq!(result["structuredContent"], payload);
}

#[tokio::test]
async fn preserves_structured_output_at_unicode_character_limit_and_uses_marker_at_zero() {
    let args = json!({ "id": "한🚀" });
    let payload = json!({ "id": "한🚀", "limit": 10, "status": "ok" });
    let expected = payload.to_string();
    let at_limit = call_demo_tool("get_item", args.clone(), expected.chars().count()).await;
    assert_eq!(at_limit["result"]["content"][0]["text"], expected);
    assert_eq!(at_limit["result"]["structuredContent"], payload);

    for args in [args, json!({ "id": "structured-items" })] {
        let at_zero = call_demo_tool("get_item", args, 0).await;
        let result = &at_zero["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        let payload: Value = serde_json::from_str(text).unwrap();
        assert!(payload["truncated"]["omitted_chars"].as_u64().unwrap() > 0);
        assert_eq!(result["structuredContent"], payload);
    }
}

#[tokio::test]
async fn coded_tool_errors_preserve_codes_and_legacy_errors_keep_their_format() {
    let response = call_demo_tool("get_item", json!({ "id": "not-found" }), 2_000).await;
    let result = &response["result"];
    let error = json!({ "ok": false, "error": { "code": "not_found", "message": "X missing" } });
    assert_eq!(result["isError"], true);
    assert_eq!(result["structuredContent"], error);
    let text = result["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), error);

    let response = call_demo_tool("get_item", json!({ "id": "internal-error" }), 2_000).await;
    assert_eq!(response["result"]["isError"], true);
    assert_eq!(
        response["result"]["content"][0]["text"],
        "internal error: backend failed"
    );
    assert!(response["result"].get("structuredContent").is_none());

    let response = call_demo_tool("unknown", json!({}), 2_000).await;
    assert_eq!(response["error"]["code"], -32602);
}

async fn call_demo_tool(name: &str, arguments: Value, max_output_chars: usize) -> Value {
    let handler = DemoHandler::new(Arc::new(AtomicUsize::new(0)));
    let config = McpServerConfig::new("demo-mcp", "0.1.0").with_max_output_chars(max_output_chars);
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": name, "arguments": arguments },
    });
    let response = handle_json_line(&request.to_string(), &config, &handler)
        .await
        .unwrap();
    serde_json::from_str(&response).unwrap()
}

#[tokio::test]
async fn structured_content_and_args_validation_through_handler() {
    let handler = DemoHandler::new(Arc::new(AtomicUsize::new(0)));
    let cfg = McpServerConfig::new("demo-mcp", "0.1.0");

    let ok_resp: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_item","arguments":{"id":"abc","limit":20}}}"#,
            &cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(ok_resp["result"]["isError"], false);
    assert_eq!(
        ok_resp["result"]["structuredContent"],
        json!({ "id": "abc", "limit": 20, "status": "ok" })
    );
    let compact_text = ok_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(compact_text).unwrap(),
        ok_resp["result"]["structuredContent"]
    );

    // Unknown argument rejected by Args::reject_unknown
    let bad_key: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_item","arguments":{"id":"abc","extra":1}}}"#,
            &cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(bad_key["result"]["isError"], true);
    assert!(bad_key["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("unsupported argument"));

    // Out-of-bounds limit rejected by Args::bounded_usize
    let bad_limit: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_item","arguments":{"id":"abc","limit":500}}}"#,
            &cfg,
            &handler,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(bad_limit["result"]["isError"], true);
    assert!(bad_limit["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("between 1 and 100"));
}

#[tokio::test]
async fn run_io_handles_8mib_overflow_and_recovers_cleanly() {
    let handler = DemoHandler::new(Arc::new(AtomicUsize::new(0)));
    let cfg = McpServerConfig::new("demo-mcp", "0.1.0");
    assert_eq!(cfg.max_line_bytes, MAX_RPC_LINE_BYTES);

    let mut input = Vec::with_capacity(MAX_RPC_LINE_BYTES + 2048);
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#);
    input.push(b'\n');
    // Line exceeding 8 MiB by 1024 bytes.
    input.extend(std::iter::repeat_n(b'A', MAX_RPC_LINE_BYTES + 1024));
    input.push(b'\n');
    // Notification (emits no line), parse error, unknown method, and final valid ping.
    input.extend_from_slice(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    input.push(b'\n');
    input.extend_from_slice(b"{not-valid-json\n");
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":2,"method":"unknown/op"}"#);
    input.push(b'\n');
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_item","arguments":"bad"}}"#);
    input.push(b'\n');
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":4,"method":"ping"}"#);
    input.push(b'\n');

    let reader = BufReader::new(input.as_slice());
    let mut output = Vec::new();
    run_io(cfg, handler, reader, &mut output).await.unwrap();

    let lines: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();

    assert_eq!(lines.len(), 6);
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[0]["result"], json!({}));

    assert_eq!(lines[1]["id"], Value::Null);
    assert_eq!(lines[1]["error"]["code"], INVALID_REQUEST);

    assert_eq!(lines[2]["error"]["code"], PARSE_ERROR);
    assert_eq!(lines[3]["id"], 2);
    assert_eq!(lines[3]["error"]["code"], METHOD_NOT_FOUND);
    assert_eq!(lines[4]["id"], 3);
    assert_eq!(lines[4]["error"]["code"], INVALID_PARAMS);

    // Recovered cleanly after 8 MiB overflow and protocol errors.
    assert_eq!(lines[5]["id"], 4);
    assert_eq!(lines[5]["result"], json!({}));
}

#[tokio::test]
async fn lazy_handler_sync_factory_retries_after_transient_error() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));

    let attempts_clone = Arc::clone(&attempts);
    let calls_clone = Arc::clone(&calls);
    let lazy = LazyMcpHandler::new(sample_tools(), move || {
        let n = attempts_clone.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            Err(McpError::internal("transient backend offline"))
        } else {
            Ok(DemoHandler::new(Arc::clone(&calls_clone)))
        }
    });

    let cfg = McpServerConfig::new("demo-mcp", "0.1.0");

    let first: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_item","arguments":{"id":"1"}}}"#,
            &cfg,
            &lazy,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(first["result"]["isError"], true);
    assert!(first["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("transient backend offline"));
    assert!(!lazy.is_initialized());

    let second: Value = serde_json::from_str(
        &handle_json_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_item","arguments":{"id":"1"}}}"#,
            &cfg,
            &lazy,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(second["result"]["isError"], false);
    assert!(lazy.is_initialized());
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

fn yielding_lazy_handler(
    attempts: &Arc<AtomicUsize>,
    fail_first: bool,
) -> LazyMcpHandler<DemoHandler> {
    let attempts = Arc::clone(attempts);
    LazyMcpHandler::new_async(sample_tools(), move || {
        let attempts = Arc::clone(&attempts);
        async move {
            let attempt = attempts.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            if fail_first && attempt == 0 {
                return Err(McpError::internal("transient backend offline"));
            }
            Ok(DemoHandler::new(Arc::new(AtomicUsize::new(0))))
        }
    })
}

#[tokio::test]
async fn lazy_handler_initializes_once_for_concurrent_first_calls_and_retries_errors() {
    let cfg = McpServerConfig::new("demo-mcp", "0.1.0");
    let line = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_item","arguments":{"id":"1"}}}"#;
    for (fail_first, expected_attempts, expected_errors) in [(false, 1, 0), (true, 2, 1)] {
        let attempts = Arc::new(AtomicUsize::new(0));
        let lazy = yielding_lazy_handler(&attempts, fail_first);
        let (cfg, handler) = (&cfg, &lazy);
        let call = || async move {
            let response = handle_json_line(line, cfg, handler).await.unwrap();
            serde_json::from_str::<Value>(&response).unwrap()
        };
        let responses = tokio::join!(call(), call(), call(), call());
        let responses = [responses.0, responses.1, responses.2, responses.3];
        let errors: Vec<_> = responses
            .iter()
            .filter(|r| r["result"]["isError"] == true)
            .collect();
        assert_eq!(errors.len(), expected_errors);
        for error in errors {
            assert!(error["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("transient backend offline"));
        }
        assert_eq!(attempts.load(Ordering::SeqCst), expected_attempts);
        assert!(lazy.is_initialized());
    }
}

#[tokio::test]
async fn dispatch_request_serves_each_method_with_the_given_protocol_versions() {
    let handler = DemoHandler::new(Arc::new(AtomicUsize::new(0)));
    let cfg = McpServerConfig::new("demo-mcp", "0.1.0").with_instructions("Be brief.");
    let dispatch = |id: u64, method: &'static str, params: Value| {
        let (cfg, handler) = (&cfg, &handler);
        async move {
            dispatch_request(
                json!(id),
                method,
                params,
                cfg,
                handler,
                STREAMABLE_HTTP_PROTOCOL_VERSIONS,
            )
            .await
        }
    };

    for (requested, negotiated) in [
        (json!({ "protocolVersion": "2025-03-26" }), "2025-03-26"),
        (json!({ "protocolVersion": "2024-11-05" }), "2025-06-18"),
        (Value::Null, "2025-06-18"),
    ] {
        let init = dispatch(1, "initialize", requested).await;
        assert_eq!(init.id, json!(1));
        let result = init.result.unwrap();
        assert_eq!(result["protocolVersion"], negotiated);
        assert_eq!(result["serverInfo"]["name"], "demo-mcp");
        assert_eq!(result["instructions"], "Be brief.");
    }

    assert_eq!(
        dispatch(2, "ping", Value::Null).await.result,
        Some(json!({}))
    );
    let list = dispatch(3, "tools/list", Value::Null).await.result.unwrap();
    assert_eq!(list["tools"].as_array().unwrap().len(), 4);

    let call = dispatch(
        4,
        "tools/call",
        json!({ "name": "get_item", "arguments": { "id": "42" } }),
    )
    .await;
    assert_eq!(call.id, json!(4));
    assert_eq!(call.result.unwrap()["structuredContent"]["id"], "42");

    let unknown = dispatch(5, "resources/list", Value::Null).await;
    assert_eq!(unknown.id, json!(5));
    assert_eq!(unknown.error.unwrap().code, METHOD_NOT_FOUND);
}

#[test]
fn catalog_and_strict_schema_validation_for_docs_sync() {
    let defs = sample_tools();
    for def in &defs {
        assert!(
            validate_schema_additional_properties(&def.input_schema).is_ok(),
            "tool '{}' failed strict schema check",
            def.name
        );
    }
    let full = tool_catalog(&defs, false);
    let ro = tool_catalog(&defs, true);
    assert_eq!(full.len(), 4);
    assert_eq!(ro.len(), 2);
}

#[tokio::test]
async fn read_only_message_overrides_only_the_blocked_write_reason() {
    let calls = Arc::new(AtomicUsize::new(0));
    let handler = DemoHandler::new(Arc::clone(&calls));
    let config = McpServerConfig::new("demo-mcp", "0.1.0").with_read_only(true);
    let params = json!({ "name": "create_item", "arguments": { "title": "t", "body": "b" } });
    let versions = STREAMABLE_HTTP_PROTOCOL_VERSIONS;
    let text = |response| {
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["result"]["isError"], true);
        value["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };

    let custom = dispatch_request_with_read_only_message(
        json!(1),
        "tools/call",
        params.clone(),
        &config,
        &handler,
        versions,
        Some("writes are disabled here"),
    )
    .await;
    assert_eq!(
        text(custom),
        "tool 'create_item' is blocked: writes are disabled here"
    );

    let default =
        dispatch_request(json!(2), "tools/call", params, &config, &handler, versions).await;
    assert_eq!(
        text(default),
        McpError::read_only_blocked("create_item").to_string()
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn lazy_image_response_retains_blocks_across_warnings_and_truncation() {
    struct Images(Vec<McpToolDef>);
    impl McpHandler for Images {
        fn tools(&self) -> &[McpToolDef] {
            &self.0
        }
        fn call_tool<'a>(
            &'a self,
            _: &'a str,
            _: Value,
        ) -> BoxFuture<'a, Result<ToolCallOutput, McpError>> {
            panic!("lazy dispatch must use the response override")
        }
        fn call_tool_response<'a>(
            &'a self,
            _: &'a str,
            _: Value,
        ) -> BoxFuture<'a, Result<ToolCallResponse, McpError>> {
            Box::pin(async {
                let out = ToolCallOutput::json_structured(&json!({"text":"한글".repeat(900)}))?;
                let mut response = ToolCallResponse::from(out)
                    .with_image("image/png", "YWJj")
                    .with_warning("one")
                    .with_warnings(["two"]);
                response.output_mut().is_error = false;
                assert_eq!(
                    response.images(),
                    &[ToolImage {
                        mime_type: "image/png".into(),
                        data: "YWJj".into()
                    }]
                );
                assert_eq!(response.output(), &response.clone().into_output());
                Ok(response)
            })
        }
    }
    let handler = LazyMcpHandler::new(sample_tools(), || Ok(Images(sample_tools())));
    for budget in [3000, 300] {
        let cfg = McpServerConfig::new("images", "1").with_max_output_chars(budget);
        let wire=handle_json_line(r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"get_cjk","arguments":{}}}"#,&cfg,&handler).await.unwrap();
        let msg: Value = serde_json::from_str(&wire).unwrap();
        let meta = &msg["result"]["structuredContent"];
        let text = msg["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), *meta);
        assert!(text.chars().count() <= budget);
        assert_eq!(meta["warnings"], json!(["one", "two"]));
        assert_eq!(
            msg,
            json!({"jsonrpc":"2.0","id":4,"result":{"content":[{"type":"text","text":text},{"type":"image","mimeType":"image/png","data":"YWJj"}],"structuredContent":meta,"isError":false}})
        );
    }
}
