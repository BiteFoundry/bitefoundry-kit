//! Stateless Streamable HTTP transport (`POST /mcp`) for `bitefoundry-mcp` handlers.
//!
//! Serves MCP `2025-03-26` (single messages and JSON-RPC batches) and `2025-06-18` (single
//! messages) as plain `application/json` responses. There is no SSE stream and no
//! `Mcp-Session-Id` session, so `GET` and `DELETE` get `405 Method Not Allowed` with
//! `Allow: POST`. Wrap the router with [`crate::harden_router`] for Host, Origin and Bearer checks.

use std::sync::Arc;

use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use bitefoundry_mcp::{
    dispatch_request_with_read_only_message, error_response, negotiate_protocol_version_from,
    JsonRpcResponse, McpHandler, McpServerConfig, INVALID_REQUEST, PARSE_ERROR,
    STREAMABLE_HTTP_PROTOCOL_VERSIONS,
};
use serde::Serialize;
use serde_json::Value;

use crate::error::{require_json_content_type, ApiError};

const PROTOCOL_VERSION_HEADER: &str = "mcp-protocol-version";

/// Version assumed when `MCP-Protocol-Version` is omitted (MCP 2025-06-18 backwards
/// compatibility rule); also the only version that allows JSON-RPC batches.
const FALLBACK_PROTOCOL_VERSION: &str = "2025-03-26";

/// Reason given for a write tool blocked on `POST /mcp`; the stdio `--read-only` flag does not
/// apply over HTTP.
const HTTP_READ_ONLY_MESSAGE: &str =
    "HTTP /mcp is read-only. On servers that offer writes, use --mcp-allow-write with a writable server and account.";

/// `(id, method, params)` of a JSON-RPC request with a string or integer `id`.
type RpcRequest = (Value, String, Value);

/// Returns an [`McpServerConfig`] for HTTP exposure with `read_only` enabled: write tools stay
/// hidden from `tools/list` and blocked on `tools/call` until the app calls
/// `.with_read_only(false)`.
pub fn default_http_mcp_config(
    server_name: impl Into<String>,
    server_version: impl Into<String>,
) -> McpServerConfig {
    McpServerConfig::new(server_name, server_version).with_read_only(true)
}

struct McpState<H> {
    config: McpServerConfig,
    handler: Arc<H>,
}

/// Builds a stateless Streamable HTTP router serving `POST /mcp` with `handler`.
///
/// - Every `/mcp` method answers `400` to an `MCP-Protocol-Version` other than `2025-03-26`
///   or `2025-06-18`; an omitted header means `2025-03-26`.
/// - `POST` needs `Content-Type: application/json` (`415`) and, when `Accept` is sent, one
///   that allows `application/json` (`406`). Bodies over `config.max_line_bytes` get `413`.
/// - Requests get `200` with a JSON-RPC response and an `MCP-Protocol-Version` header;
///   notifications and client responses get `202` with no body; malformed messages get `400`
///   with a JSON-RPC error.
pub fn mcp_router<H: McpHandler + 'static>(config: McpServerConfig, handler: Arc<H>) -> Router {
    let body_limit = DefaultBodyLimit::max(config.max_line_bytes);
    Router::new()
        .route("/mcp", post(handle_post::<H>).layer(body_limit))
        .route_layer(middleware::from_fn(check_protocol_version))
        .with_state(Arc::new(McpState { config, handler }))
}

/// Runs before method dispatch, so `GET` / `DELETE` with a bad version also get `400`.
async fn check_protocol_version(request: Request, next: Next) -> Response {
    match request.headers().get(PROTOCOL_VERSION_HEADER) {
        Some(value) if streamable_version(value).is_none() => ApiError::bad_request(
            "unsupported MCP-Protocol-Version (expected 2025-03-26 or 2025-06-18)",
        )
        .into_response(),
        _ => next.run(request).await,
    }
}

fn streamable_version(value: &HeaderValue) -> Option<&'static str> {
    let value = value.to_str().ok()?;
    STREAMABLE_HTTP_PROTOCOL_VERSIONS
        .iter()
        .copied()
        .find(|version| *version == value)
}

async fn handle_post<H: McpHandler + 'static>(
    State(state): State<Arc<McpState<H>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    require_json_content_type(&headers)?;
    if !accepts_json(&headers) {
        return Err(ApiError::new(
            StatusCode::NOT_ACCEPTABLE,
            "not_acceptable",
            "Accept must allow application/json",
        ));
    }
    let version = headers
        .get(PROTOCOL_VERSION_HEADER)
        .and_then(streamable_version)
        .unwrap_or(FALLBACK_PROTOCOL_VERSION);
    let items = match serde_json::from_slice(&body) {
        Ok(Value::Array(items)) => items,
        Ok(single) => return Ok(handle_single(&state, version, single).await),
        Err(err) => {
            let reply = error_response(Value::Null, PARSE_ERROR, format!("parse error: {err}"));
            return Ok(bad_request(reply));
        }
    };
    if items.is_empty() {
        return Ok(bad_request(invalid(Value::Null, "empty batch")));
    }
    if version != FALLBACK_PROTOCOL_VERSION {
        let reason = "JSON-RPC batches need MCP-Protocol-Version 2025-03-26";
        return Ok(bad_request(invalid(Value::Null, reason)));
    }
    let mut replies = Vec::new();
    for item in items {
        match classify(item) {
            Ok(Some(request)) => replies.push(dispatch(&state, request).await),
            Ok(None) => {}
            Err((id, reason)) => replies.push(invalid(id, reason)),
        }
    }
    if replies.is_empty() {
        return Ok(StatusCode::ACCEPTED.into_response());
    }
    Ok(with_version(version, replies))
}

async fn handle_single<H: McpHandler>(
    state: &McpState<H>,
    version: &'static str,
    message: Value,
) -> Response {
    match classify(message) {
        Ok(None) => StatusCode::ACCEPTED.into_response(),
        Err((id, reason)) => bad_request(invalid(id, reason)),
        Ok(Some(request)) => {
            let version = if request.1 == "initialize" {
                let requested = request.2.get("protocolVersion").and_then(Value::as_str);
                negotiate_protocol_version_from(requested, STREAMABLE_HTTP_PROTOCOL_VERSIONS)
            } else {
                version
            };
            with_version(version, dispatch(state, request).await)
        }
    }
}

async fn dispatch<H: McpHandler>(
    state: &McpState<H>,
    (id, method, params): RpcRequest,
) -> JsonRpcResponse {
    let handler = state.handler.as_ref();
    let versions = STREAMABLE_HTTP_PROTOCOL_VERSIONS;
    let read_only = Some(HTTP_READ_ONLY_MESSAGE);
    dispatch_request_with_read_only_message(
        id,
        &method,
        params,
        &state.config,
        handler,
        versions,
        read_only,
    )
    .await
}

/// Sorts one JSON-RPC message: `Ok(Some)` is a request to dispatch, `Ok(None)` a
/// notification or client response (`202`), `Err` the `(id, reason)` of an `INVALID_REQUEST`.
fn classify(message: Value) -> Result<Option<RpcRequest>, (Value, &'static str)> {
    let Value::Object(mut object) = message else {
        return Err((Value::Null, "expected a JSON object"));
    };
    let id = object.remove("id");
    let request_id = id.clone().filter(is_request_id);
    let reply_id = request_id.clone().unwrap_or(Value::Null);
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err((reply_id, "jsonrpc must be \"2.0\""));
    }
    let is_response = object.contains_key("result") != object.contains_key("error");
    match (object.remove("method"), request_id) {
        (Some(Value::String(_)), None) if id.is_none() => Ok(None),
        (Some(Value::String(method)), Some(id)) => {
            let params = object.remove("params").unwrap_or(Value::Null);
            Ok(Some((id, method, params)))
        }
        (Some(Value::String(_)), None) => Err((reply_id, "id must be a string or integer")),
        (None, Some(_)) if is_response => Ok(None),
        _ => Err((reply_id, "expected a request, notification or response")),
    }
}

fn is_request_id(id: &Value) -> bool {
    match id {
        Value::String(_) => true,
        Value::Number(number) => number.is_i64() || number.is_u64(),
        _ => false,
    }
}

/// RFC 9110 §12.5.1: the most specific range matching `application/json` decides
/// (`application/json` > `application/*` > `*/*`, highest `q` on ties) and must have `q > 0`.
/// A request without `Accept` accepts anything.
fn accepts_json(headers: &HeaderMap) -> bool {
    let mut present = false;
    let mut best: Option<(u8, f32)> = None;
    for value in headers.get_all(header::ACCEPT) {
        present = true;
        for range in value.to_str().unwrap_or_default().split(',') {
            let (media, params) = range.split_once(';').unwrap_or((range, ""));
            let media = media.trim();
            let specificity = if media.eq_ignore_ascii_case("application/json") {
                3
            } else if media.eq_ignore_ascii_case("application/*") {
                2
            } else if media == "*/*" {
                1
            } else {
                continue;
            };
            let q = params
                .split(';')
                .filter_map(|param| param.split_once('='))
                .find(|(name, _)| name.trim().eq_ignore_ascii_case("q"))
                .map_or(1.0, |(_, q)| q.trim().parse().unwrap_or(0.0));
            if best.is_none_or(|(s, best_q)| specificity > s || (specificity == s && q > best_q)) {
                best = Some((specificity, q));
            }
        }
    }
    !present || best.is_some_and(|(_, q)| q > 0.0)
}

fn invalid(id: Value, reason: &str) -> JsonRpcResponse {
    error_response(id, INVALID_REQUEST, format!("invalid request: {reason}"))
}

fn bad_request(reply: JsonRpcResponse) -> Response {
    (StatusCode::BAD_REQUEST, Json(reply)).into_response()
}

fn with_version(version: &'static str, body: impl Serialize) -> Response {
    ([(PROTOCOL_VERSION_HEADER, version)], Json(body)).into_response()
}
