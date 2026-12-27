//! Reusable stdio JSON-RPC 2.0 Model Context Protocol (MCP) server framework for BiteFoundry apps.
//!
//! Provides bounded line framing (8 MiB default cap), MCP protocol version negotiation,
//! typed tool definitions and annotations, strict `Args<'a>` validation, lazy backend
//! initialization, `--read-only` policies, `"confirm": true` safety gates, `structuredContent`,
//! and UTF-8 char-boundary safe output truncation.
//!
//! # Example
//!
//! ```rust
//! use bitefoundry_mcp::{
//!     negotiate_protocol_version, truncate_output_chars, McpToolDef, ToolAnnotations,
//!     tool_catalog, validate_schema_additional_properties,
//! };
//! use serde_json::json;
//!
//! let schema = json!({
//!     "type": "object",
//!     "properties": { "query": { "type": "string" } },
//!     "required": ["query"],
//!     "additionalProperties": false
//! });
//! assert!(validate_schema_additional_properties(&schema).is_ok());
//!
//! let tools = vec![
//!     McpToolDef::read_only("search", "Search cached items", schema)
//!         .with_annotations(ToolAnnotations::read_only().with_title("Search")),
//! ];
//! assert_eq!(tool_catalog(&tools, true).len(), 1);
//! assert_eq!(negotiate_protocol_version(Some("2025-06-18")), "2025-06-18");
//! assert!(truncate_output_chars("가나다라마바", 3).starts_with("가나다"));
//! ```
//!
//! ## Validating tool arguments and `"confirm": true`
//!
//! ```rust
//! use bitefoundry_mcp::Args;
//! use serde_json::json;
//!
//! let payload = json!({ "id": "item-1", "confirm": true });
//! let args = Args::new(&payload).expect("json object");
//! args.reject_unknown(&["id", "confirm"]).expect("no extra keys");
//! assert_eq!(args.required_str("id").expect("id"), "item-1");
//! args.required_true("confirm").expect("explicit confirm");
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod args;
pub mod catalog;
pub mod error;
pub mod protocol;
pub mod server;
pub mod tool;

pub use args::Args;
pub use catalog::{
    assert_mcp_schema_portable, assert_tool_annotations_contract, check_mcp_schema_portable,
    invalid_op_params_error, op_failed_error, OpCatalog, OpMode, OpSpec,
};
pub use error::{McpError, McpResult};
pub use protocol::{
    error_response, error_response_with_data, negotiate_protocol_version,
    negotiate_protocol_version_from, parse_request, read_line_bounded, success_response,
    BoundedLine, JsonRpcError, JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS,
    INVALID_REQUEST, LATEST_PROTOCOL_VERSION, MAX_RPC_LINE_BYTES, METHOD_NOT_FOUND, PARSE_ERROR,
    STREAMABLE_HTTP_PROTOCOL_VERSIONS, SUPPORTED_PROTOCOL_VERSIONS,
};
pub use server::{
    dispatch_request, dispatch_request_with_read_only_message, handle_json_line, run_io, run_stdio,
    truncate_output_chars, BoxFuture, LazyMcpHandler, McpHandler, McpServerConfig, ReadOnlyPolicy,
    DEFAULT_MAX_OUTPUT_CHARS,
};
pub use tool::{
    tool_catalog, validate_schema_additional_properties, McpToolDef, ToolAnnotations,
    ToolCallOutput, ToolCallResponse, ToolImage,
};
