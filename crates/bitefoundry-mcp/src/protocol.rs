//! JSON-RPC 2.0 wire types, MCP protocol version negotiation, and bounded stdio line framing.

use std::io;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// Default hard cap on a single incoming newline-delimited JSON-RPC frame (8 MiB).
pub const MAX_RPC_LINE_BYTES: usize = 8 * 1024 * 1024;

/// MCP protocol versions supported by this framework, ordered oldest to newest.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];

/// MCP protocol versions accepted over Streamable HTTP (introduced in `2025-03-26`), oldest first.
pub const STREAMABLE_HTTP_PROTOCOL_VERSIONS: &[&str] = &["2025-03-26", "2025-06-18"];

/// Newest MCP protocol version advertised when the client omits or requests an unknown version.
pub const LATEST_PROTOCOL_VERSION: &str = "2025-06-18";

/// JSON-RPC 2.0 error code: invalid JSON received by the server.
pub const PARSE_ERROR: i64 = -32700;

/// JSON-RPC 2.0 error code: JSON is not a valid request object.
pub const INVALID_REQUEST: i64 = -32600;

/// JSON-RPC 2.0 error code: requested method does not exist.
pub const METHOD_NOT_FOUND: i64 = -32601;

/// JSON-RPC 2.0 error code: invalid method parameters.
pub const INVALID_PARAMS: i64 = -32602;

/// JSON-RPC 2.0 error code: internal JSON-RPC error.
pub const INTERNAL_ERROR: i64 = -32603;

/// Negotiates an MCP protocol version against [`SUPPORTED_PROTOCOL_VERSIONS`].
///
/// Echoes `requested` if supported; otherwise falls back to [`LATEST_PROTOCOL_VERSION`].
pub fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    negotiate_protocol_version_from(requested, SUPPORTED_PROTOCOL_VERSIONS)
}

/// Negotiates an MCP protocol version against `supported` (ordered oldest to newest).
///
/// Echoes `requested` if supported; otherwise falls back to the newest entry of `supported`
/// (or [`LATEST_PROTOCOL_VERSION`] when `supported` is empty).
pub fn negotiate_protocol_version_from<'a>(
    requested: Option<&str>,
    supported: &[&'a str],
) -> &'a str {
    requested
        .and_then(|req| supported.iter().copied().find(|&version| version == req))
        .or_else(|| supported.last().copied())
        .unwrap_or(LATEST_PROTOCOL_VERSION)
}

/// Outcome of reading a single bounded newline-delimited line from an async buffered reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedLine {
    /// End of stream reached with no trailing data.
    Eof,
    /// A complete UTF-8 line within the configured byte cap (trailing `\r\n` / `\n` stripped).
    Line(String),
    /// Line exceeded `max_bytes`; the remainder up to the next `\n` (or EOF) was drained safely.
    TooLong,
}

/// Reads a single newline-delimited UTF-8 line without allocating more than `max_bytes`.
///
/// If a line exceeds `max_bytes`, this function drops its accumulated buffer immediately,
/// drains the remaining bytes until `\n` or EOF without growing memory, and returns
/// [`BoundedLine::TooLong`] so the caller can emit an error response and continue reading
/// subsequent frames cleanly.
pub async fn read_line_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<BoundedLine> {
    let mut buf = Vec::new();
    let mut oversized = false;

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if oversized {
                return Ok(BoundedLine::TooLong);
            }
            if buf.is_empty() {
                return Ok(BoundedLine::Eof);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            let line = String::from_utf8(buf)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            return Ok(BoundedLine::Line(line));
        }

        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if !oversized {
                let slice = if available[..pos].ends_with(b"\r") {
                    &available[..pos - 1]
                } else {
                    &available[..pos]
                };
                if buf.len().saturating_add(slice.len()) > max_bytes {
                    oversized = true;
                    buf = Vec::new();
                } else {
                    buf.extend_from_slice(slice);
                }
            }
            reader.consume(pos + 1);
            if oversized {
                return Ok(BoundedLine::TooLong);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            let line = String::from_utf8(buf)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            return Ok(BoundedLine::Line(line));
        }

        let len = available.len();
        if !oversized {
            if buf.len().saturating_add(len) > max_bytes {
                oversized = true;
                buf = Vec::new();
            } else {
                buf.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }
}

/// Incoming JSON-RPC 2.0 request or notification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcRequest {
    /// Protocol version string (must be `"2.0"`).
    pub jsonrpc: String,
    /// Optional request identifier (`None` indicates a JSON-RPC notification).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    /// RPC method name (e.g. `"initialize"`, `"ping"`, `"tools/list"`, `"tools/call"`).
    pub method: String,
    /// Optional method parameters (defaults to `Value::Null` if absent).
    #[serde(default)]
    pub params: Value,
}

impl JsonRpcRequest {
    /// Returns `true` if this message is a JSON-RPC notification and must not receive a response.
    pub fn is_notification(&self) -> bool {
        self.id.is_none() || self.method.starts_with("notifications/")
    }
}

/// JSON-RPC 2.0 error object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcError {
    /// Numeric JSON-RPC error code.
    pub code: i64,
    /// Short human-readable error message.
    pub message: String,
    /// Optional structured error details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Outgoing JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    /// Protocol version string (`"2.0"`).
    pub jsonrpc: String,
    /// Request identifier echoed from the corresponding request (or `null` on parse/request error).
    pub id: Value,
    /// Successful result payload (mutually exclusive with `error`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Error payload (mutually exclusive with `result`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    /// Serializes the response to a compact single-line JSON string without trailing newline.
    pub fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| {
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"serialization failed"}}"#
                .to_string()
        })
    }

    /// Serializes the response as a newline-terminated JSON-RPC 2.0 wire frame.
    pub fn to_json_line(&self) -> String {
        let mut line = self.to_json_string();
        line.push('\n');
        line
    }
}

/// Constructs a successful JSON-RPC 2.0 response.
pub fn success_response(id: Value, result: Value) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: Some(result),
        error: None,
    }
}

/// Constructs a JSON-RPC 2.0 error response.
pub fn error_response(id: Value, code: i64, message: impl Into<String>) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message: message.into(),
            data: None,
        }),
    }
}

/// Constructs a JSON-RPC 2.0 error response with additional structured `data`.
pub fn error_response_with_data(
    id: Value,
    code: i64,
    message: impl Into<String>,
    data: Value,
) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(JsonRpcError {
            code,
            message: message.into(),
            data: Some(data),
        }),
    }
}

/// Parses and validates a single JSON-RPC 2.0 request line.
///
/// Returns `Err(Box<JsonRpcResponse>)` with [`PARSE_ERROR`] or [`INVALID_REQUEST`] when framing
/// fails.
pub fn parse_request(line: &str) -> Result<JsonRpcRequest, Box<JsonRpcResponse>> {
    let value: Value = serde_json::from_str(line.trim()).map_err(|err| {
        Box::new(error_response(
            Value::Null,
            PARSE_ERROR,
            format!("parse error: {err}"),
        ))
    })?;

    let Value::Object(mut object) = value else {
        return Err(Box::new(error_response(
            Value::Null,
            INVALID_REQUEST,
            "invalid request: expected a JSON object",
        )));
    };

    let id = object.remove("id");

    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(Box::new(error_response(
            id.unwrap_or(Value::Null),
            INVALID_REQUEST,
            "invalid request: jsonrpc must be \"2.0\"",
        )));
    }

    let Some(Value::String(method)) = object.remove("method") else {
        return Err(Box::new(error_response(
            id.unwrap_or(Value::Null),
            INVALID_REQUEST,
            "invalid request: method must be a string",
        )));
    };

    let params = object.remove("params").unwrap_or(Value::Null);

    Ok(JsonRpcRequest {
        jsonrpc: "2.0".to_string(),
        id,
        method,
        params,
    })
}

#[cfg(test)]
mod tests {
    use tokio::io::BufReader;

    use super::*;

    #[test]
    fn negotiates_supported_and_fallback_protocol_versions() {
        assert_eq!(negotiate_protocol_version(Some("2024-11-05")), "2024-11-05");
        assert_eq!(negotiate_protocol_version(Some("2025-03-26")), "2025-03-26");
        assert_eq!(negotiate_protocol_version(Some("2025-06-18")), "2025-06-18");
        assert_eq!(
            negotiate_protocol_version(Some("2099-01-01")),
            LATEST_PROTOCOL_VERSION
        );
        assert_eq!(negotiate_protocol_version(None), LATEST_PROTOCOL_VERSION);
    }

    #[test]
    fn negotiates_against_a_custom_supported_list() {
        let http = STREAMABLE_HTTP_PROTOCOL_VERSIONS;
        assert_eq!(
            negotiate_protocol_version_from(Some("2025-03-26"), http),
            "2025-03-26"
        );
        assert_eq!(
            negotiate_protocol_version_from(Some("2025-06-18"), http),
            "2025-06-18"
        );
        assert_eq!(
            negotiate_protocol_version_from(Some("2024-11-05"), http),
            "2025-06-18"
        );
        assert_eq!(negotiate_protocol_version_from(None, http), "2025-06-18");
        assert_eq!(
            negotiate_protocol_version_from(Some("2099-01-01"), &["2024-11-05"]),
            "2024-11-05"
        );
        assert_eq!(
            negotiate_protocol_version_from(Some("2024-11-05"), &[]),
            LATEST_PROTOCOL_VERSION
        );
    }

    #[tokio::test]
    async fn read_line_bounded_drains_oversized_and_recovers_on_next_line() {
        let mut input = Vec::new();
        input.extend_from_slice(b"first\r\n");
        input.extend_from_slice(&vec![b'x'; 256]);
        input.push(b'\n');
        input.extend_from_slice(b"after-overflow\n");

        let mut reader = BufReader::with_capacity(16, input.as_slice());

        assert_eq!(
            read_line_bounded(&mut reader, 64).await.unwrap(),
            BoundedLine::Line("first".to_string())
        );
        assert_eq!(
            read_line_bounded(&mut reader, 64).await.unwrap(),
            BoundedLine::TooLong
        );
        assert_eq!(
            read_line_bounded(&mut reader, 64).await.unwrap(),
            BoundedLine::Line("after-overflow".to_string())
        );
        assert_eq!(
            read_line_bounded(&mut reader, 64).await.unwrap(),
            BoundedLine::Eof
        );
    }

    #[tokio::test]
    async fn read_line_bounded_handles_oversized_line_at_eof_without_newline() {
        let input = vec![b'a'; 128];
        let mut reader = BufReader::with_capacity(16, input.as_slice());
        assert_eq!(
            read_line_bounded(&mut reader, 32).await.unwrap(),
            BoundedLine::TooLong
        );
        assert_eq!(
            read_line_bounded(&mut reader, 32).await.unwrap(),
            BoundedLine::Eof
        );
    }

    #[test]
    fn parse_request_validates_jsonrpc_envelope() {
        let err = parse_request("not json").unwrap_err();
        assert_eq!(err.error.as_ref().unwrap().code, PARSE_ERROR);

        let err = parse_request("[1, 2, 3]").unwrap_err();
        assert_eq!(err.error.as_ref().unwrap().code, INVALID_REQUEST);

        let err = parse_request(r#"{"jsonrpc":"1.0","id":7,"method":"ping"}"#).unwrap_err();
        assert_eq!(err.id, serde_json::json!(7));
        assert_eq!(err.error.as_ref().unwrap().code, INVALID_REQUEST);

        let err = parse_request(r#"{"jsonrpc":"2.0","id":8,"method":123}"#).unwrap_err();
        assert_eq!(err.id, serde_json::json!(8));
        assert_eq!(err.error.as_ref().unwrap().code, INVALID_REQUEST);

        let req =
            parse_request(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).unwrap();
        assert!(req.is_notification());
    }
}
