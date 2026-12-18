//! Stdio JSON-RPC 2.0 MCP server loop, lazy backend support, policy guards, and output truncation.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::OnceCell;

use crate::error::McpError;
use crate::protocol::{
    error_response, negotiate_protocol_version_from, parse_request, read_line_bounded,
    success_response, BoundedLine, JsonRpcResponse, INVALID_PARAMS, INVALID_REQUEST,
    MAX_RPC_LINE_BYTES, METHOD_NOT_FOUND, SUPPORTED_PROTOCOL_VERSIONS,
};
use crate::tool::{tool_catalog, McpToolDef, ToolCallOutput, ToolCallResponse};

/// Boxed `Send` future returned by [`McpHandler::call_tool`].
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Default maximum character budget for MCP tool text responses before truncation.
pub const DEFAULT_MAX_OUTPUT_CHARS: usize = 32_000;
const TRUNCATION_HINT: &str = "narrow the request or raise --max-output-chars";

/// Controls how `--read-only` mode behaves for `tools/list` and `tools/call`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReadOnlyPolicy {
    /// Hide non-read-only tools from `tools/list` AND reject them on `tools/call`.
    #[default]
    HideFromListAndReject,
    /// Keep all tools visible in `tools/list` (with `readOnlyHint: false`) and reject on `tools/call`.
    RejectOnCall,
}

/// Configuration for the stdio MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    /// Server name reported in `initialize.serverInfo.name`.
    pub server_name: String,
    /// Server version reported in `initialize.serverInfo.version`.
    pub server_version: String,
    /// Optional server-level instructions returned in `initialize.instructions`.
    pub instructions: Option<String>,
    /// When `true`, all tools whose `annotations.read_only_hint == false` are blocked.
    pub read_only: bool,
    /// Determines whether write tools are also hidden from `tools/list` in read-only mode.
    pub read_only_policy: ReadOnlyPolicy,
    /// Character budget for `content[0].text`. Longer JSON outputs shrink the largest top-level
    /// array, or known body/message/query text, when possible and use the same JSON for
    /// `structuredContent` if provided.
    /// A minimal JSON omission marker may exceed extremely small budgets.
    pub max_output_chars: usize,
    /// Maximum incoming JSON-RPC frame size in bytes (default: 8 MiB).
    pub max_line_bytes: usize,
}

impl McpServerConfig {
    /// Creates a new configuration with safe defaults (32,000 char output cap, 8 MiB line cap).
    pub fn new(server_name: impl Into<String>, server_version: impl Into<String>) -> Self {
        Self {
            server_name: server_name.into(),
            server_version: server_version.into(),
            instructions: None,
            read_only: false,
            read_only_policy: ReadOnlyPolicy::HideFromListAndReject,
            max_output_chars: DEFAULT_MAX_OUTPUT_CHARS,
            max_line_bytes: MAX_RPC_LINE_BYTES,
        }
    }

    /// Sets optional server instructions advertised during `initialize`.
    pub fn with_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    /// Enables or disables `--read-only` enforcement.
    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Sets the [`ReadOnlyPolicy`] used when `read_only` is enabled.
    pub fn with_read_only_policy(mut self, policy: ReadOnlyPolicy) -> Self {
        self.read_only_policy = policy;
        self
    }

    /// Sets the maximum output character budget before truncation.
    pub fn with_max_output_chars(mut self, max_output_chars: usize) -> Self {
        self.max_output_chars = max_output_chars;
        self
    }

    /// Sets the maximum incoming JSON-RPC line length in bytes.
    pub fn with_max_line_bytes(mut self, max_line_bytes: usize) -> Self {
        self.max_line_bytes = max_line_bytes;
        self
    }
}

/// Application-specific MCP tool registry and async dispatcher.
pub trait McpHandler: Send + Sync {
    /// Returns the static or prebuilt slice of registered tools.
    fn tools(&self) -> &[McpToolDef];

    /// Dispatches a validated `tools/call` invocation.
    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolCallOutput, McpError>>;

    /// Override to return image content alongside the usual tool output.
    fn call_tool_response<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolCallResponse, McpError>> {
        Box::pin(async move { self.call_tool(name, args).await.map(Into::into) })
    }
}

type LazyInitFn<H> = Box<dyn Fn() -> BoxFuture<'static, Result<H, McpError>> + Send + Sync>;

/// Wrapper that defers backend (database, auth, network) initialization until the first
/// permitted `tools/call`.
///
/// Protocol methods (`initialize`, `ping`, `tools/list`, notifications) and rejected calls
/// (`--read-only`, missing `"confirm": true`, unknown tool) never trigger the initializer.
/// Concurrent first calls share a single initializer run; a failed run leaves the handler
/// uninitialized so the next call retries.
pub struct LazyMcpHandler<H> {
    tools: Vec<McpToolDef>,
    init: LazyInitFn<H>,
    inner: OnceCell<Arc<H>>,
}

impl<H: McpHandler + 'static> LazyMcpHandler<H> {
    /// Creates a lazy handler initialized synchronously on first permitted `tools/call`.
    pub fn new<F>(tools: Vec<McpToolDef>, init: F) -> Self
    where
        F: Fn() -> Result<H, McpError> + Send + Sync + 'static,
    {
        let init = Arc::new(init);
        Self {
            tools,
            init: Box::new(move || {
                let init = Arc::clone(&init);
                Box::pin(async move { init() })
            }),
            inner: OnceCell::new(),
        }
    }

    /// Creates a lazy handler initialized asynchronously on first permitted `tools/call`.
    pub fn new_async<F, Fut>(tools: Vec<McpToolDef>, init: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<H, McpError>> + Send + 'static,
    {
        Self {
            tools,
            init: Box::new(move || Box::pin(init())),
            inner: OnceCell::new(),
        }
    }

    /// Returns `true` if the underlying backend handler has already been initialized.
    pub fn is_initialized(&self) -> bool {
        self.inner.initialized()
    }

    async fn get_or_init(&self) -> Result<Arc<H>, McpError> {
        self.inner
            .get_or_try_init(|| async { (self.init)().await.map(Arc::new) })
            .await
            .map(Arc::clone)
    }
}

impl<H: McpHandler + 'static> McpHandler for LazyMcpHandler<H> {
    fn tools(&self) -> &[McpToolDef] {
        &self.tools
    }

    fn call_tool<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolCallOutput, McpError>> {
        Box::pin(async move {
            let handler = self.get_or_init().await?;
            handler.call_tool(name, args).await
        })
    }

    fn call_tool_response<'a>(
        &'a self,
        name: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolCallResponse, McpError>> {
        Box::pin(async move {
            self.get_or_init()
                .await?
                .call_tool_response(name, args)
                .await
        })
    }
}

/// Truncates `text` on a UTF-8 character boundary when it exceeds `max_chars`, appending a clear
/// omission marker.
pub fn truncate_output_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut char_indices = text.char_indices();
    if let Some((byte_idx, _)) = char_indices.nth(max_chars) {
        let omitted = 1 + char_indices.count();
        let kept = &text[..byte_idx];
        format!(
            "{kept}\n\n... [truncated {omitted} chars; narrow request or raise --max-output-chars]"
        )
    } else {
        text.to_string()
    }
}

/// Processes a single JSON-RPC 2.0 MCP message line.
///
/// Returns `None` for empty lines and notifications, or `Some(json_string)` for requests.
pub async fn handle_json_line<H: McpHandler + ?Sized>(
    line: &str,
    config: &McpServerConfig,
    handler: &H,
) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let req = match parse_request(trimmed) {
        Ok(req) => req,
        Err(err_resp) => return Some(err_resp.to_json_string()),
    };

    if req.is_notification() {
        return None;
    }

    let id = req.id.unwrap_or(Value::Null);
    let response = dispatch_request(
        id,
        &req.method,
        req.params,
        config,
        handler,
        SUPPORTED_PROTOCOL_VERSIONS,
    )
    .await;
    Some(response.to_json_string())
}

/// Dispatches one parsed MCP request (`initialize`, `ping`, `tools/list`, `tools/call`) and
/// negotiates `initialize` against `supported_versions` (ordered oldest to newest).
///
/// Transports call this after framing and notification filtering; [`handle_json_line`] passes
/// [`SUPPORTED_PROTOCOL_VERSIONS`] for stdio. Unknown methods return [`METHOD_NOT_FOUND`].
pub async fn dispatch_request<H: McpHandler + ?Sized>(
    id: Value,
    method: &str,
    params: Value,
    config: &McpServerConfig,
    handler: &H,
    supported_versions: &[&str],
) -> JsonRpcResponse {
    dispatch_request_with_read_only_message(
        id,
        method,
        params,
        config,
        handler,
        supported_versions,
        None,
    )
    .await
}

/// [`dispatch_request`] with a transport-specific reason for write tools blocked by
/// `config.read_only`: `Some(reason)` answers `tool '<name>' is blocked: <reason>`, `None`
/// keeps the stdio `--read-only` message.
pub async fn dispatch_request_with_read_only_message<H: McpHandler + ?Sized>(
    id: Value,
    method: &str,
    params: Value,
    config: &McpServerConfig,
    handler: &H,
    supported_versions: &[&str],
    read_only_message: Option<&str>,
) -> JsonRpcResponse {
    match method {
        "initialize" => {
            let requested = params.get("protocolVersion").and_then(Value::as_str);
            let protocol_version = negotiate_protocol_version_from(requested, supported_versions);
            let mut result = Map::new();
            result.insert(
                "protocolVersion".to_string(),
                Value::String(protocol_version.to_string()),
            );
            result.insert(
                "capabilities".to_string(),
                json!({ "tools": { "listChanged": false } }),
            );
            result.insert(
                "serverInfo".to_string(),
                json!({
                    "name": config.server_name,
                    "version": config.server_version,
                }),
            );
            if let Some(instructions) = &config.instructions {
                result.insert(
                    "instructions".to_string(),
                    Value::String(instructions.clone()),
                );
            }
            success_response(id, Value::Object(result))
        }
        "ping" => success_response(id, json!({})),
        "tools/list" => {
            let hide_writes = config.read_only
                && config.read_only_policy == ReadOnlyPolicy::HideFromListAndReject;
            let tools = tool_catalog(handler.tools(), hide_writes);
            success_response(id, json!({ "tools": tools }))
        }
        "tools/call" => handle_tool_call(id, params, config, handler, read_only_message).await,
        other => error_response(id, METHOD_NOT_FOUND, format!("Method not found: {other}")),
    }
}

async fn handle_tool_call<H: McpHandler + ?Sized>(
    id: Value,
    params: Value,
    config: &McpServerConfig,
    handler: &H,
    read_only_message: Option<&str>,
) -> crate::protocol::JsonRpcResponse {
    let mut params = match params {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    let arguments = params.remove("arguments");
    let Some(name) = params
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.trim().is_empty())
    else {
        return error_response(
            id,
            INVALID_PARAMS,
            "tools/call requires non-empty string parameter 'name'",
        );
    };

    let arguments = match arguments {
        None | Some(Value::Null) => json!({}),
        Some(v @ Value::Object(_)) => v,
        Some(_) => {
            return error_response(
                id,
                INVALID_PARAMS,
                "tools/call parameter 'arguments' must be a JSON object",
            );
        }
    };

    let Some(tool_def) = handler.tools().iter().find(|t| t.name == name) else {
        return error_response(id, INVALID_PARAMS, McpError::unknown_tool(name).to_string());
    };

    if config.read_only && !tool_def.is_read_only() {
        let message = match read_only_message {
            Some(reason) => format!("tool '{}' is blocked: {reason}", tool_def.name),
            None => McpError::read_only_blocked(&tool_def.name).to_string(),
        };
        return format_tool_output(
            id,
            ToolCallOutput::error(message).into(),
            config.max_output_chars,
            tool_def.is_read_only(),
        );
    }

    if tool_def.requires_confirm {
        let confirmed = arguments
            .get("confirm")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !confirmed {
            return format_tool_output(
                id,
                ToolCallOutput::error(McpError::confirmation_required(&tool_def.name).to_string())
                    .into(),
                config.max_output_chars,
                tool_def.is_read_only(),
            );
        }
    }

    let output = match handler.call_tool_response(name, arguments).await {
        Ok(output) => output,
        Err(McpError::Coded { code, message }) => {
            ToolCallOutput::coded_error(&code, &message).into()
        }
        Err(err) => ToolCallOutput::error(err.to_string()).into(),
    };
    format_tool_output(id, output, config.max_output_chars, tool_def.is_read_only())
}

fn format_tool_output(
    id: Value,
    response: ToolCallResponse,
    max_output_chars: usize,
    is_read_only: bool,
) -> crate::protocol::JsonRpcResponse {
    let (mut output, images) = response.into_parts();
    let original_chars = output.text.chars().count();
    if original_chars > max_output_chars {
        let structured = output.structured_content.take();
        let had_structured = structured.is_some();
        let json = structured.or_else(|| serde_json::from_str(&output.text).ok());
        if let Some(mut value) = json {
            if truncate_json_array(&mut value, max_output_chars, is_read_only).is_none() {
                let warnings = value
                    .get("warnings")
                    .filter(|w| w.as_array().is_some_and(|items| !items.is_empty()))
                    .cloned();
                value = truncate_json_string(value, max_output_chars, is_read_only).unwrap_or_else(
                    || omission_fallback(warnings, original_chars, max_output_chars),
                );
            }
            output.text = value.to_string();
            output.structured_content = had_structured.then_some(value);
        } else {
            output.text = truncate_output_chars(&output.text, max_output_chars);
        }
    }
    let mut result = Map::new();
    let mut content = vec![json!({"type":"text","text":output.text})];
    content.extend(
        images
            .into_iter()
            .map(|image| json!({"type":"image","mimeType":image.mime_type,"data":image.data})),
    );
    result.insert("content".to_string(), Value::Array(content));
    if let Some(structured) = output.structured_content {
        result.insert("structuredContent".to_string(), structured);
    }
    result.insert("isError".to_string(), Value::Bool(output.is_error));
    success_response(id, Value::Object(result))
}

fn truncate_json_array(value: &mut Value, max_chars: usize, is_read_only: bool) -> Option<()> {
    let object = value.as_object_mut()?;
    let lists: Vec<_> = object
        .iter()
        .filter(|(key, v)| is_list(key, v))
        .map(|(key, v)| (key.clone(), v.to_string().chars().count()))
        .collect();
    let (key, mut array_chars) = lists.iter().max_by_key(|(_, width)| *width)?.clone();
    let len = object[&key].as_array()?.len();
    let count_key = list_count_key(object, lists.len(), len, is_read_only);
    let mut marker = json!({ "omitted_items": 0, "hint": TRUNCATION_HINT });
    let empty_array = Value::Array(Vec::new());
    let zero = json!(0);
    // Measure the surrounding object without changing the payload on failure.
    let mut envelope: BTreeMap<_, _> = object.iter().map(|(k, v)| (k.as_str(), v)).collect();
    envelope.insert(&key, &empty_array);
    envelope.insert("truncated", &marker);
    if let Some(count_key) = count_key {
        envelope.insert(count_key, &zero);
    }
    // Less "[]" and each "0", which the loop adds back at their real widths.
    let fixed_chars = serde_json::to_string(&envelope).ok()?.chars().count()
        - 3
        - usize::from(count_key.is_some());
    drop(envelope);

    let items = object.get_mut(&key)?.as_array_mut()?;
    let mut kept = len;
    while fixed_chars + array_chars + digits(len - kept) + count_key.map_or(0, |_| digits(kept))
        > max_chars
    {
        kept = kept.checked_sub(1)?;
        array_chars -= items[kept].to_string().chars().count() + usize::from(kept > 0);
    }
    marker["omitted_items"] = json!(len - kept);
    items.truncate(kept);
    if let Some(count_key) = count_key {
        object.insert(count_key.into(), json!(kept));
    }
    object.insert("truncated".into(), marker);
    Some(())
}

fn digits(n: usize) -> usize {
    n.checked_ilog10().unwrap_or(0) as usize + 1
}

/// A non-empty root array other than `warnings`: a list the output budget may shorten.
fn is_list(key: &str, value: &Value) -> bool {
    key != "truncated" && key != "warnings" && value.as_array().is_some_and(|v| !v.is_empty())
}

/// The root `returned` (else `count`) that echoes the length of the only list in a read-only
/// response. Write results (created counts), multi-list responses, `total` and the
/// `has_more`/`next_cursor` pair are never rewritten; `truncated` reports the omission.
fn list_count_key(
    object: &Map<String, Value>,
    lists: usize,
    len: usize,
    is_read_only: bool,
) -> Option<&'static str> {
    if !is_read_only || lists != 1 {
        return None;
    }
    ["returned", "count"]
        .into_iter()
        .find(|key| object.get(*key).and_then(Value::as_u64) == Some(len as u64))
}

fn omitted_chars_marker(count: usize) -> Value {
    json!({ "omitted_chars": count, "hint": TRUNCATION_HINT })
}

/// Last-resort output: the omission marker, plus root `"warnings"` when both fit `max_chars`.
fn omission_fallback(warnings: Option<Value>, omitted_chars: usize, max_chars: usize) -> Value {
    let marker = omitted_chars_marker(omitted_chars);
    warnings
        .map(|warnings| json!({ "warnings": warnings, "truncated": marker }))
        .filter(|candidate| candidate.to_string().chars().count() <= max_chars)
        .unwrap_or_else(|| json!({ "truncated": marker }))
}

/// Root string fields holding body, message or query text: the only text the budget shortens.
const BODY_KEYS: &[&str] = &[
    "body",
    "markdown",
    "raw_markdown",
    "raw_xhtml",
    "body_markdown",
    "body_plain",
    "content",
    "text",
    "description",
    "html",
    "message",
];
/// Root objects whose [`BODY_KEYS`] strings are body text too (`issue.description`, ...).
const BODY_CONTAINERS: &[&str] = &[
    "issue", "page", "message", "document", "note", "item", "error",
];

/// A body text field: a root key, or a root container plus its inner key.
type BodyPath = (String, Option<String>);

/// Shortens body text so ids, titles, cursors and `warnings` survive: empties the longest
/// bodies one by one (and once, the root lists) until the rest fits, then keeps the longest
/// prefix of the last body that still fits. `None` when no body text can make it fit.
fn truncate_json_string(mut value: Value, max_chars: usize, is_read_only: bool) -> Option<Value> {
    let mut bodies = body_fields(value.as_object()?);
    bodies.sort_by_key(|(_, text)| std::cmp::Reverse(text.chars().count()));
    let (mut omitted_chars, mut omitted_items) = (0, 0);
    let mut last = None;
    for (i, (path, text)) in bodies.iter().enumerate() {
        omitted_chars += text.chars().count();
        *body_mut(&mut value, path) = Value::String(String::new());
        last = Some((path, text));
        if i == 0 && !fits(&mut value, omitted_chars, omitted_items, max_chars) {
            omitted_items = clear_lists(&mut value, is_read_only);
        }
        if fits(&mut value, omitted_chars, omitted_items, max_chars) {
            break;
        }
    }
    let (path, text) = last?;
    if !fits(&mut value, omitted_chars, omitted_items, max_chars) {
        return None;
    }

    // Search character boundaries against the serialized width, including escapes and metadata.
    let total = text.chars().count();
    let earlier = omitted_chars - total;
    let keep = |value: &mut Value, end: usize, kept: usize| {
        *body_mut(value, path) = json!(&text[..end]);
        fits(value, earlier + total - kept, omitted_items, max_chars)
    };
    if !keep(&mut value, text.len(), total) {
        let ends: Vec<_> = text
            .char_indices()
            .map(|(i, _)| i)
            .take(max_chars.saturating_add(1))
            .enumerate()
            .collect();
        let fitting = ends.partition_point(|&(kept, end)| keep(&mut value, end, kept));
        let (kept, end) = ends[fitting.checked_sub(1)?];
        keep(&mut value, end, kept);
    }
    Some(value)
}

fn body_fields(object: &Map<String, Value>) -> Vec<(BodyPath, String)> {
    let mut bodies = Vec::new();
    for (key, value) in object {
        match value {
            Value::String(text) if key == "query" || BODY_KEYS.contains(&key.as_str()) => {
                bodies.push(((key.clone(), None), text.clone()));
            }
            Value::Object(inner) if BODY_CONTAINERS.contains(&key.as_str()) => {
                for (inner_key, inner_value) in inner {
                    if let (true, Some(text)) = (
                        BODY_KEYS.contains(&inner_key.as_str()),
                        inner_value.as_str(),
                    ) {
                        bodies.push(((key.clone(), Some(inner_key.clone())), text.to_owned()));
                    }
                }
            }
            _ => {}
        }
    }
    bodies.retain(|(_, text)| !text.is_empty());
    bodies
}

fn body_mut<'a>(value: &'a mut Value, (key, inner): &BodyPath) -> &'a mut Value {
    match inner {
        Some(inner) => &mut value[key][inner],
        None => &mut value[key],
    }
}

/// Empties every root list (keeping `warnings`) and returns how many items were dropped.
fn clear_lists(value: &mut Value, is_read_only: bool) -> usize {
    let Some(object) = value.as_object_mut() else {
        return 0;
    };
    let lists: Vec<_> = object
        .iter()
        .filter(|(key, v)| is_list(key, v))
        .map(|(key, _)| key.clone())
        .collect();
    let omitted = lists
        .iter()
        .filter_map(|key| {
            object
                .get_mut(key)
                .and_then(Value::as_array_mut)
                .map(std::mem::take)
        })
        .map(|items| items.len())
        .sum();
    if let Some(count_key) = list_count_key(object, lists.len(), omitted, is_read_only) {
        object.insert(count_key.into(), json!(0));
    }
    omitted
}

/// Sets the `truncated` marker (positive counts only; none when nothing was omitted) and
/// reports whether the serialized `value` fits `max_chars`.
fn fits(value: &mut Value, omitted_chars: usize, omitted_items: usize, max_chars: usize) -> bool {
    let mut marker: Map<String, Value> = [
        ("omitted_chars", omitted_chars),
        ("omitted_items", omitted_items),
    ]
    .into_iter()
    .filter(|&(_, count)| count > 0)
    .map(|(key, count)| (key.to_owned(), json!(count)))
    .collect();
    if let Some(object) = value.as_object_mut() {
        if marker.is_empty() {
            object.remove("truncated");
        } else {
            marker.insert("hint".into(), json!(TRUNCATION_HINT));
            object.insert("truncated".into(), Value::Object(marker));
        }
    }
    value.to_string().chars().count() <= max_chars
}

/// Runs the stdio MCP server over arbitrary async buffered reader and writer streams.
pub async fn run_io<H, R, W>(
    config: McpServerConfig,
    handler: H,
    mut reader: R,
    mut writer: W,
) -> Result<(), McpError>
where
    H: McpHandler,
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    loop {
        match read_line_bounded(&mut reader, config.max_line_bytes).await? {
            BoundedLine::Eof => break,
            BoundedLine::TooLong => {
                let err = error_response(
                    Value::Null,
                    INVALID_REQUEST,
                    format!(
                        "invalid request: line exceeds {} byte limit",
                        config.max_line_bytes
                    ),
                );
                writer.write_all(err.to_json_line().as_bytes()).await?;
                writer.flush().await?;
            }
            BoundedLine::Line(line) => {
                if let Some(resp) = handle_json_line(&line, &config, &handler).await {
                    writer.write_all(resp.as_bytes()).await?;
                    writer.write_all(b"\n").await?;
                    writer.flush().await?;
                }
            }
        }
    }
    Ok(())
}

/// Runs the MCP server on `tokio::io::stdin` and `tokio::io::stdout`.
pub async fn run_stdio<H: McpHandler>(config: McpServerConfig, handler: H) -> Result<(), McpError> {
    let reader = BufReader::new(tokio::io::stdin());
    let writer = tokio::io::stdout();
    run_io(config, handler, reader, writer).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn truncate(payload: &Value, max_chars: usize) -> Value {
        truncate_for(payload, max_chars, true)
    }

    fn truncate_for(payload: &Value, max_chars: usize, is_read_only: bool) -> Value {
        let output = ToolCallOutput::json_structured(payload).unwrap();
        let result = format_tool_output(Value::Null, output.into(), max_chars, is_read_only)
            .result
            .unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        let value: Value = serde_json::from_str(text).unwrap();
        assert_eq!(result["structuredContent"], value);
        value
    }

    fn marker(payload: &Value) -> Value {
        omitted_chars_marker(payload.to_string().chars().count())
    }

    #[test]
    fn string_truncation_keeps_warnings_while_clearing_other_arrays() {
        let payload = json!({
            "body": "x".repeat(500),
            "links": vec![1; 300],
            "warnings": ["partial"],
        });
        let value = truncate(&payload, 300);
        assert!(value.to_string().chars().count() <= 300);
        assert!(!value["body"].as_str().unwrap().is_empty());
        assert_eq!(value["links"], json!([]));
        assert_eq!(value["warnings"], json!(["partial"]));
    }

    #[test]
    fn array_truncation_never_picks_the_warnings_array() {
        let warnings = vec!["w".repeat(40); 10];
        let payload = json!({ "items": vec![1; 100], "warnings": warnings });
        let value = truncate(&payload, 600);
        assert!(value.to_string().chars().count() <= 600);
        assert_eq!(value["warnings"], json!(warnings));
        let kept = value["items"].as_array().unwrap().len();
        assert!(kept > 0 && kept < 100);
        assert_eq!(value["truncated"]["omitted_items"], 100 - kept);
    }

    #[test]
    fn final_fallback_keeps_short_warnings_beside_the_marker() {
        let payload = json!({ "a": vec![1; 300], "b": vec![2; 300], "warnings": ["partial"] });
        let value = truncate(&payload, 200);
        assert_eq!(
            value,
            json!({ "warnings": ["partial"], "truncated": marker(&payload) })
        );
        assert!(value.to_string().chars().count() <= 200);
    }

    #[test]
    fn final_fallback_drops_warnings_that_do_not_fit() {
        let short = json!({ "a": vec![1; 300], "b": vec![2; 300], "warnings": ["partial"] });
        let long = json!({ "a": vec![1; 300], "b": vec![2; 300], "warnings": ["w".repeat(300)] });
        for (payload, max_chars) in [(&long, 200), (&short, 32), (&short, 0)] {
            assert_eq!(
                truncate(payload, max_chars),
                json!({ "truncated": marker(payload) })
            );
        }
    }

    fn kept_items(value: &Value, key: &str, max_chars: usize) -> usize {
        assert!(value.to_string().chars().count() <= max_chars);
        let kept = value[key].as_array().unwrap().len();
        assert!(kept > 0, "{value}");
        kept
    }

    #[test]
    fn write_results_keep_their_count_when_the_list_is_cut() {
        let payload = json!({ "count": 50, "issues": vec!["ENG-1 created"; 50] });
        let value = truncate_for(&payload, 400, false);
        let kept = kept_items(&value, "issues", 400);
        assert_eq!(value["count"], 50);
        assert_eq!(value["truncated"]["omitted_items"], 50 - kept);
    }

    #[test]
    fn read_only_single_list_reports_returned_rows_and_keeps_paging() {
        let rows = vec!["row"; 50];
        let paged = json!({
            "items": rows, "returned": 50, "total": 120, "has_more": true, "next_cursor": "c-50",
        });
        let value = truncate(&paged, 300);
        let kept = kept_items(&value, "items", 300);
        assert_eq!(value["returned"], kept);
        assert_eq!(value["truncated"]["omitted_items"], 50 - kept);
        assert_eq!(
            (&value["total"], &value["has_more"], &value["next_cursor"]),
            (&json!(120), &json!(true), &json!("c-50"))
        );

        let counted = truncate(&json!({ "tasks": rows, "count": 50 }), 200);
        assert_eq!(counted["count"], kept_items(&counted, "tasks", 200));
    }

    #[test]
    fn multi_list_read_keeps_its_count() {
        let payload =
            json!({ "count": 30, "issues": vec!["issue"; 30], "attachments": vec!["file"; 30] });
        let value = truncate(&payload, 400);
        assert!(value.to_string().chars().count() <= 400);
        assert_eq!(value["count"], 30);
        assert!(value["truncated"]["omitted_items"].as_u64().unwrap() > 0);
    }

    #[test]
    fn nested_issue_description_is_cut_while_identifier_and_title_survive() {
        let description = "d".repeat(50_000);
        let payload = json!({
            "ok": true,
            "issue": { "identifier": "ENG-100", "title": "Crash", "description": description },
        });
        let value = truncate(&payload, 2_000);
        assert!(value.to_string().chars().count() <= 2_000);
        assert_eq!(value["ok"], true);
        assert_eq!(value["issue"]["identifier"], "ENG-100");
        assert_eq!(value["issue"]["title"], "Crash");
        let kept = value["issue"]["description"].as_str().unwrap().len();
        assert!(
            kept > 1_000
                && description.starts_with(value["issue"]["description"].as_str().unwrap())
        );
        assert_eq!(value["truncated"]["omitted_chars"], 50_000 - kept);
        assert!(value["truncated"].get("omitted_items").is_none());
    }

    #[test]
    fn multiple_bodies_shrink_longest_first_and_keep_id_and_e_tag() {
        let payload = json!({
            "id": "page-1",
            "e_tag": "W/\"etag-7\"",
            "raw_xhtml": "x".repeat(6_000),
            "body_markdown": "m".repeat(3_000),
            "body_plain": "p".repeat(2_000),
        });
        let value = truncate(&payload, 4_000);
        assert!(value.to_string().chars().count() <= 4_000);
        assert_eq!(value["id"], "page-1");
        assert_eq!(value["e_tag"], "W/\"etag-7\"");
        assert_eq!(value["raw_xhtml"], "");
        assert_eq!(value["body_plain"], payload["body_plain"]);
        let kept = value["body_markdown"].as_str().unwrap().len();
        assert!(kept > 1_000);
        assert_eq!(value["truncated"]["omitted_chars"], 6_000 + 3_000 - kept);
        // One more markdown character no longer fits.
        let mut longer = value.clone();
        longer["body_markdown"] = json!("m".repeat(kept + 1));
        longer["truncated"]["omitted_chars"] = json!(6_000 + 3_000 - kept - 1);
        assert!(longer.to_string().chars().count() > 4_000);
    }

    #[test]
    fn clearing_lists_reports_items_without_a_zero_char_count() {
        let payload = json!({ "body": "short note", "a": vec![1; 300], "b": vec![2; 300] });
        let value = truncate(&payload, 200);
        assert!(value.to_string().chars().count() <= 200);
        assert_eq!(value["body"], "short note");
        assert_eq!((&value["a"], &value["b"]), (&json!([]), &json!([])));
        assert_eq!(
            value["truncated"],
            json!({ "omitted_items": 600, "hint": TRUNCATION_HINT })
        );

        let single = json!({ "body": "b".repeat(500), "items": vec![1; 300], "count": 300 });
        let value = truncate(&single, 300);
        assert_eq!((&value["items"], &value["count"]), (&json!([]), &json!(0)));
        assert_eq!(value["truncated"]["omitted_items"], 300);
        assert!(value["truncated"]["omitted_chars"].as_u64().unwrap() > 0);
    }
}
