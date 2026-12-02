//! MCP tool definitions, annotations, outputs, catalog projection, and schema hygiene checks.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::McpError;

/// MCP behavioral hints attached to a tool in `tools/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolAnnotations {
    /// Optional human-readable display title for the tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// When `true`, the tool does not modify remote or local state.
    #[serde(rename = "readOnlyHint")]
    pub read_only_hint: bool,
    /// When `true`, the tool may perform irreversible or destructive changes.
    #[serde(rename = "destructiveHint")]
    pub destructive_hint: bool,
    /// When `Some(true)`, repeated calls with identical arguments have no additional effect.
    #[serde(
        rename = "idempotentHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub idempotent_hint: Option<bool>,
    /// When `Some(true)`, the tool interacts with external systems beyond a closed local dataset.
    #[serde(
        rename = "openWorldHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub open_world_hint: Option<bool>,
}

impl ToolAnnotations {
    /// Annotations for a read-only, non-destructive, idempotent tool.
    pub fn read_only() -> Self {
        Self {
            title: None,
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: Some(true),
            open_world_hint: None,
        }
    }

    /// Annotations for a non-destructive mutating tool.
    pub fn write() -> Self {
        Self {
            title: None,
            read_only_hint: false,
            destructive_hint: false,
            idempotent_hint: None,
            open_world_hint: None,
        }
    }

    /// Annotations for a destructive mutating tool.
    pub fn destructive() -> Self {
        Self {
            title: None,
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: Some(false),
            open_world_hint: None,
        }
    }

    /// Sets the human-readable `title`.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Sets `idempotentHint`.
    pub fn with_idempotent(mut self, idempotent: bool) -> Self {
        self.idempotent_hint = Some(idempotent);
        self
    }

    /// Sets `openWorldHint`.
    pub fn with_open_world(mut self, open_world: bool) -> Self {
        self.open_world_hint = Some(open_world);
        self
    }
}

/// Definition of a single MCP tool exposed via `tools/list` and dispatched via `tools/call`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpToolDef {
    /// Unique tool identifier used in `tools/call`.
    pub name: String,
    /// Concise description shown to the client/agent.
    pub description: String,
    /// JSON Schema (`type: "object"`) describing accepted parameters.
    pub input_schema: Value,
    /// MCP annotations describing read-only/destructive/idempotent/open-world hints.
    pub annotations: ToolAnnotations,
    /// When `true`, the server enforces `"confirm": true` (literal boolean) before dispatch.
    pub requires_confirm: bool,
}

impl McpToolDef {
    /// Creates a new tool definition with explicit annotations (`requires_confirm: false`).
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
        annotations: ToolAnnotations,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
            annotations,
            requires_confirm: false,
        }
    }

    /// Creates a read-only tool definition.
    pub fn read_only(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self::new(
            name,
            description,
            input_schema,
            ToolAnnotations::read_only(),
        )
    }

    /// Creates a non-destructive write tool definition.
    pub fn write(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self::new(name, description, input_schema, ToolAnnotations::write())
    }

    /// Creates a destructive write tool definition with `requires_confirm = true`.
    pub fn destructive(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            input_schema,
            annotations: ToolAnnotations::destructive(),
            requires_confirm: true,
        }
    }

    /// Overrides the tool's [`ToolAnnotations`].
    pub fn with_annotations(mut self, annotations: ToolAnnotations) -> Self {
        self.annotations = annotations;
        self
    }

    /// Sets whether the server enforces `"confirm": true` prior to calling the handler.
    pub fn with_requires_confirm(mut self, requires_confirm: bool) -> Self {
        self.requires_confirm = requires_confirm;
        self
    }

    /// Returns `true` if this tool is marked read-only via `annotations.read_only_hint`.
    pub fn is_read_only(&self) -> bool {
        self.annotations.read_only_hint
    }

    /// Serializes this definition to the MCP `tools/list` JSON object representation.
    pub fn to_mcp_value(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": self.annotations,
        })
    }
}

/// Result returned by a tool implementation.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallOutput {
    /// Text payload emitted in `content[0].text` (subject to `max_output_chars` truncation).
    pub text: String,
    /// Optional structured JSON payload emitted in `structuredContent`.
    pub structured_content: Option<Value>,
    /// Whether the MCP tool call result should set `"isError": true`.
    pub is_error: bool,
}

impl ToolCallOutput {
    /// Constructs a successful plain-text output.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            structured_content: None,
            is_error: false,
        }
    }

    /// Constructs an error tool output (`isError: true`).
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            text: message.into(),
            structured_content: None,
            is_error: true,
        }
    }

    /// Constructs a coded tool error with JSON text and matching structured content.
    pub fn coded_error(code: &str, message: &str) -> Self {
        let structured = json!({ "ok": false, "error": { "code": code, "message": message } });
        Self::error(structured.to_string()).with_structured_content(structured)
    }

    /// Serializes `value` as compact JSON text (`isError: false`, no `structuredContent`).
    pub fn json<T: Serialize>(value: &T) -> Result<Self, McpError> {
        let text = serde_json::to_string(value)
            .map_err(|err| McpError::internal(format!("failed to serialize tool output: {err}")))?;
        Ok(Self::text(text))
    }

    /// Serializes `value` as pretty-printed JSON text (`isError: false`, no `structuredContent`).
    pub fn json_pretty<T: Serialize>(value: &T) -> Result<Self, McpError> {
        let text = serde_json::to_string_pretty(value)
            .map_err(|err| McpError::internal(format!("failed to serialize tool output: {err}")))?;
        Ok(Self::text(text))
    }

    /// Serializes `value` as BOTH compact JSON text AND `structuredContent`.
    pub fn json_structured<T: Serialize>(value: &T) -> Result<Self, McpError> {
        let structured = serde_json::to_value(value)
            .map_err(|err| McpError::internal(format!("failed to serialize tool output: {err}")))?;
        let text = serde_json::to_string(&structured)
            .map_err(|err| McpError::internal(format!("failed to serialize tool output: {err}")))?;
        Ok(Self {
            text,
            structured_content: Some(structured),
            is_error: false,
        })
    }

    /// Marks whether this output represents a tool-level error (`isError`).
    pub fn with_error(mut self, is_error: bool) -> Self {
        self.is_error = is_error;
        self
    }

    /// Attaches an explicit `structuredContent` JSON value.
    pub fn with_structured_content(mut self, value: Value) -> Self {
        self.structured_content = Some(value);
        self
    }
}

/// Projects tool definitions into the MCP `tools/list` JSON catalog.
///
/// When `read_only` is `true`, only tools with `annotations.read_only_hint == true` are included.
/// Directly usable by `tests/docs_sync.rs` across BiteFoundry applications.
pub fn tool_catalog(defs: &[McpToolDef], read_only: bool) -> Vec<Value> {
    defs.iter()
        .filter(|def| !read_only || def.is_read_only())
        .map(McpToolDef::to_mcp_value)
        .collect()
}

/// Validates that a tool's `inputSchema` is a strict JSON object declaring
/// `"additionalProperties": false`.
pub fn validate_schema_additional_properties(schema: &Value) -> Result<(), String> {
    let Some(obj) = schema.as_object() else {
        return Err("inputSchema must be a JSON object".to_string());
    };
    if obj.get("type").and_then(Value::as_str) != Some("object") {
        return Err("inputSchema must declare \"type\": \"object\"".to_string());
    }
    if obj.get("additionalProperties").and_then(Value::as_bool) != Some(false) {
        return Err("inputSchema must declare \"additionalProperties\": false".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_catalog_filters_read_only_and_preserves_annotations() {
        let defs = vec![
            McpToolDef::read_only(
                "list_items",
                "List items",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            )
            .with_annotations(
                ToolAnnotations::read_only()
                    .with_title("List Items")
                    .with_open_world(true),
            ),
            McpToolDef::write(
                "create_item",
                "Create item",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            McpToolDef::destructive(
                "delete_item",
                "Delete item",
                json!({
                    "type": "object",
                    "properties": { "confirm": { "type": "boolean" } },
                    "additionalProperties": false
                }),
            ),
        ];

        let full = tool_catalog(&defs, false);
        assert_eq!(full.len(), 3);
        assert_eq!(full[0]["annotations"]["title"], "List Items");
        assert_eq!(full[0]["annotations"]["readOnlyHint"], true);
        assert_eq!(full[0]["annotations"]["openWorldHint"], true);
        assert_eq!(full[2]["annotations"]["destructiveHint"], true);

        let ro = tool_catalog(&defs, true);
        assert_eq!(ro.len(), 1);
        assert_eq!(ro[0]["name"], "list_items");
    }

    #[test]
    fn validate_schema_checks_additional_properties_false() {
        let valid = json!({
            "type": "object",
            "properties": { "id": { "type": "string" } },
            "additionalProperties": false
        });
        assert!(validate_schema_additional_properties(&valid).is_ok());

        let missing_flag = json!({ "type": "object", "properties": {} });
        assert!(validate_schema_additional_properties(&missing_flag).is_err());

        let allows_additional = json!({ "type": "object", "additionalProperties": true });
        assert!(validate_schema_additional_properties(&allows_additional).is_err());

        let wrong_type = json!({ "type": "array", "additionalProperties": false });
        assert!(validate_schema_additional_properties(&wrong_type).is_err());
    }

    #[test]
    fn json_structured_emits_compact_text_and_structured_content() {
        let payload = json!({ "ok": true, "count": 3 });
        let out = ToolCallOutput::json_structured(&payload).unwrap();
        assert!(!out.is_error);
        assert_eq!(out.structured_content, Some(payload.clone()));
        assert_eq!(serde_json::from_str::<Value>(&out.text).unwrap(), payload);
        assert!(!out.text.contains('\n'));
    }
}
