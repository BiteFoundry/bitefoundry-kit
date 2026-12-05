# bitefoundry-mcp

Shared stdio JSON-RPC 2.0 Model Context Protocol (MCP) server framework for BiteFoundry applications.

Designed to stay ultra-lean (zero `bitefoundry-*`, HTTP, SQLite, or cloud SDK dependencies — only `serde`, `serde_json`, `tokio`, and `thiserror`), with `#![forbid(unsafe_code)]` and `#![cfg_attr(not(test), deny(clippy::unwrap_used))]` enforced crate-wide.

## Modules

| Module | Key Types & Functions | Purpose |
| --- | --- | --- |
| [`protocol`](src/protocol.rs) | `MAX_RPC_LINE_BYTES`, `SUPPORTED_PROTOCOL_VERSIONS`, `STREAMABLE_HTTP_PROTOCOL_VERSIONS`, `negotiate_protocol_version`, `negotiate_protocol_version_from`, `BoundedLine`, `read_line_bounded`, `JsonRpcRequest`, `JsonRpcResponse`, `JsonRpcError`, `parse_request`, `success_response`, `error_response` | 8 MiB OOM-safe bounded line framing, protocol version negotiation (`2024-11-05` / `2025-03-26` / `2025-06-18`), and JSON-RPC 2.0 envelopes |
| [`tool`](src/tool.rs) | `ToolAnnotations`, `McpToolDef`, `ToolCallOutput` (`with_warning(s)`), `tool_catalog`, `validate_schema_additional_properties` | Tool definitions, behavioral annotations, compact/structured outputs, `docs_sync`-ready catalog projection, and strict schema validation |
| [`args`](src/args.rs) | `Args<'a>` (`optional_str`, `required_str`, `required_text`, `required_true`, `optional_bool`, `optional_usize`, `optional_u64`, `optional_i64`, `optional_str_array`, `required_str_array`, `reject_unknown`, `bounded_usize`) | Typed JSON object argument extraction, unknown-key rejection, and numeric range bounds |
| [`server`](src/server.rs) | `ReadOnlyPolicy`, `McpServerConfig`, `McpHandler`, `LazyMcpHandler`, `BoxFuture`, `truncate_output_chars`, `handle_json_line`, `dispatch_request`, `run_io`, `run_stdio` | Async stdio server loop, deferred backend initialization, `--read-only` policies, `"confirm": true` safety gate, and UTF-8 safe output truncation |
| [`error`](src/error.rs) | `McpError`, `McpResult` | Typed framework error variants (`InvalidParams`, `UnknownTool`, `ReadOnlyBlocked`, `ConfirmationRequired`, `Internal`, `Io`) |

## License

MIT — see [LICENSE](LICENSE).
