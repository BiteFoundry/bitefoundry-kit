//! Operation catalog shared by the BiteFoundry Office MCP adapters.
//!
//! Each app registers one [`OpSpec`] per `(op, action)` in an [`OpCatalog`]. The same specs drive
//! request validation, the progressive `<app>_help` tool, and the CI check
//! [`assert_mcp_schema_portable`].
//!
//! ```rust
//! use bitefoundry_mcp::{OpCatalog, OpMode, OpSpec};
//! use serde_json::json;
//!
//! let catalog = OpCatalog::new(
//!     "xlsx",
//!     vec![OpSpec::new(
//!         "table",
//!         "tables",
//!         "List tables",
//!         OpMode::ReadOnly,
//!         json!({ "properties": { "path": { "type": "string" } }, "required": ["path"] }),
//!         json!({ "type": "object", "properties": {}, "additionalProperties": false }),
//!         json!({ "op": "table", "action": "list", "path": "book.xlsx" }),
//!     )
//!     .with_action("list")],
//! );
//! let args = json!({ "op": "table", "action": "list", "path": "book.xlsx" });
//! assert_eq!(catalog.validate_inspect_request(&args).unwrap().op, "table");
//! // The error side is a finished tool output: a handler returns it as `Ok(output)`.
//! let output = catalog.validate_inspect_request(&json!({ "op": "table" })).unwrap_err();
//! assert!(output.is_error);
//! ```

use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::tool::{validate_schema_additional_properties, McpToolDef, ToolCallOutput};

/// Which tool an operation belongs to and whether it can share an `ops` batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpMode {
    /// Called through `<app>_inspect`.
    ReadOnly,
    /// Called through `<app>_edit`, alone or together with other batch edits.
    BatchEdit,
    /// Called through `<app>_edit` as the only item in `ops`.
    StandaloneEdit,
}

/// One operation: its schemas, help text, and a callable example.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OpSpec {
    /// `snake_case` operation name.
    pub op: String,
    /// Optional `snake_case` sub-action, such as `list` for `("table", "list")`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Heading the operation is grouped under in the help overview.
    pub category: String,
    /// One-line summary.
    pub summary: String,
    /// JSON Schema for the root-level keys (`path`, `dir`, `output_path`, flags).
    ///
    /// The envelope keys (`op`/`action`/`params` for inspect, `ops` for edit) are checked by the
    /// catalog and only reach this schema when its `properties` declares them, so
    /// `"additionalProperties": false` works without listing them.
    pub root_requirements: Value,
    /// JSON Schema for `params`; an omitted `params` is validated as `{}`.
    pub params_schema: Value,
    /// Complete tool arguments: `{op, path, params}` for inspect or `{path, ops: [...]}` for edit.
    pub full_request_example: Value,
    /// Inspect/edit placement.
    pub mode: OpMode,
}

impl OpSpec {
    /// Creates a spec without a sub-action.
    pub fn new(
        op: impl Into<String>,
        category: impl Into<String>,
        summary: impl Into<String>,
        mode: OpMode,
        root_requirements: Value,
        params_schema: Value,
        full_request_example: Value,
    ) -> Self {
        Self {
            op: op.into(),
            action: None,
            category: category.into(),
            summary: summary.into(),
            root_requirements,
            params_schema,
            full_request_example,
            mode,
        }
    }

    /// Sets the sub-action.
    pub fn with_action(mut self, action: impl Into<String>) -> Self {
        self.action = Some(action.into());
        self
    }

    fn label(&self) -> String {
        match &self.action {
            Some(action) => format!("{}/{action}", self.op),
            None => self.op.clone(),
        }
    }
}

/// Registered operations of one app.
#[derive(Debug, Clone, PartialEq)]
pub struct OpCatalog {
    app: String,
    specs: Vec<OpSpec>,
}

impl OpCatalog {
    /// Creates a catalog; `app` is the tool prefix (`docx` for `docx_help`, `docx_edit`, ...).
    pub fn new(app: impl Into<String>, specs: Vec<OpSpec>) -> Self {
        Self {
            app: app.into(),
            specs,
        }
    }

    /// All registered specs in registration order.
    pub fn specs(&self) -> &[OpSpec] {
        &self.specs
    }

    /// Specs matching `(op, action)` exactly, or every spec of `op` when `action` is `None`.
    pub fn find(&self, op: &str, action: Option<&str>) -> Vec<&OpSpec> {
        self.specs
            .iter()
            .filter(|s| s.op == op && (action.is_none() || s.action.as_deref() == action))
            .collect()
    }

    /// Renders `<app>_help`: an overview without `op`, full specs with it, and a recoverable
    /// error listing the valid names when `op` or `action` is unknown.
    pub fn help(&self, op: Option<&str>, action: Option<&str>) -> ToolCallOutput {
        let app = &self.app;
        let usage = format!(
            "Call {app}_help with op (and action) for schemas and an example. Send read_only ops \
             to {app}_inspect; send batch_edit and standalone_edit ops to {app}_edit in ops[], \
             a standalone_edit op as the only item."
        );
        let Some(op) = op else {
            return structured(json!({ "categories": self.overview(), "usage": usage }));
        };
        let specs = self.find(op, action);
        if specs.is_empty() {
            return self.invalid(None, op, action, self.unknown_message(op, action), None);
        }
        structured(json!({ "specs": specs, "usage": usage }))
    }

    /// Validates `<app>_inspect` arguments `{op, action?, params?, ...root}`.
    pub fn validate_inspect_request(&self, args: &Value) -> Result<&OpSpec, ToolCallOutput> {
        self.validate_item(args, args, None)
    }

    /// Validates `<app>_edit` arguments `{ops: [{op, action?, params?}], ...root}` and returns the
    /// spec of each item in order.
    pub fn validate_edit_request(&self, args: &Value) -> Result<Vec<&OpSpec>, ToolCallOutput> {
        match args.get("ops").and_then(Value::as_array) {
            Some(ops) if !ops.is_empty() => ops
                .iter()
                .enumerate()
                .map(|(index, item)| self.validate_edit_op(args, item, index))
                .collect(),
            _ => Err(self.invalid(
                None,
                "",
                None,
                "'ops' must be a non-empty array of {op, action?, params?}".to_string(),
                None,
            )),
        }
    }

    /// Validates `item` at 0-based `op_index` of `root["ops"]`.
    pub fn validate_edit_op(
        &self,
        root: &Value,
        item: &Value,
        op_index: usize,
    ) -> Result<&OpSpec, ToolCallOutput> {
        self.validate_item(root, item, Some(op_index))
    }

    /// Validates `root` against `spec.root_requirements` and `params` against `spec.params_schema`.
    pub fn validate_op_request(
        &self,
        spec: &OpSpec,
        root: &Value,
        params: &Value,
    ) -> Result<(), String> {
        let envelope: &[&str] = match spec.mode {
            OpMode::ReadOnly => &["op", "action", "params"],
            OpMode::BatchEdit | OpMode::StandaloneEdit => &["ops"],
        };
        let declared = &spec.root_requirements["properties"];
        let root: Map<String, Value> = root
            .as_object()
            .ok_or("request must be a JSON object")?
            .iter()
            .filter(|(key, _)| !envelope.contains(&key.as_str()) || declared.get(key).is_some())
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        check_value(&spec.root_requirements, &Value::Object(root), "request")?;
        check_value(&spec.params_schema, params, "params")
    }

    /// Shared inspect (`op_index: None`) and edit (`Some`) path.
    fn validate_item(
        &self,
        root: &Value,
        item: &Value,
        op_index: Option<usize>,
    ) -> Result<&OpSpec, ToolCallOutput> {
        let op = item.get("op").and_then(Value::as_str).unwrap_or_default();
        let action = item.get("action").and_then(Value::as_str);
        let fail = |message: String, spec| Err(self.invalid(op_index, op, action, message, spec));

        if op.is_empty() {
            return fail("'op' must be a non-empty string".to_string(), None);
        }
        if action.is_none() && item.get("action").is_some_and(|a| !a.is_null()) {
            return fail("'action' must be a string".to_string(), None);
        }
        let Some(spec) = self
            .specs
            .iter()
            .find(|s| s.op == op && s.action.as_deref() == action)
        else {
            return fail(self.unknown_message(op, action), None);
        };

        let app = &self.app;
        if op_index.is_none() && spec.mode != OpMode::ReadOnly {
            return fail(format!("'{op}' is an edit op; call {app}_edit"), Some(spec));
        }
        if op_index.is_some() {
            if spec.mode == OpMode::ReadOnly {
                let message = format!("'{op}' is a read-only op; call {app}_inspect");
                return fail(message, Some(spec));
            }
            let batch_len = root
                .get("ops")
                .and_then(Value::as_array)
                .map_or(1, Vec::len);
            if spec.mode == OpMode::StandaloneEdit && batch_len > 1 {
                let message = format!("'{op}' must be the only item in 'ops'");
                return fail(message, Some(spec));
            }
            let stray = item.as_object().and_then(|o| {
                o.keys()
                    .find(|k| !["op", "action", "params"].contains(&k.as_str()))
            });
            if let Some(key) = stray {
                let message = format!("unknown key '{key}' in ops item; put it inside 'params'");
                return fail(message, Some(spec));
            }
        }

        let no_params = json!({});
        let params = item.get("params").unwrap_or(&no_params);
        match self.validate_op_request(spec, root, params) {
            Ok(()) => Ok(spec),
            Err(message) => fail(message, Some(spec)),
        }
    }

    fn overview(&self) -> Value {
        let mut categories = Map::new();
        for spec in &self.specs {
            let entries = categories
                .entry(spec.category.as_str())
                .or_insert_with(|| json!([]));
            let Value::Array(entries) = entries else {
                continue;
            };
            // Actions of one op share an entry unless they belong to different tools.
            let existing = entries
                .iter_mut()
                .find(|e| e["op"] == spec.op.as_str() && e["mode"] == json!(spec.mode));
            match existing {
                Some(entry) => {
                    let summary = entry["summary"].as_str().unwrap_or_default();
                    entry["summary"] = format!("{summary}; {}", spec.summary).into();
                    if let Some(action) = &spec.action {
                        match entry["actions"].as_array_mut() {
                            Some(actions) => actions.push(json!(action)),
                            None => entry["actions"] = json!([action]),
                        }
                    }
                }
                None => {
                    let mut entry =
                        json!({ "op": spec.op, "mode": spec.mode, "summary": spec.summary });
                    if let Some(action) = &spec.action {
                        entry["actions"] = json!([action]);
                    }
                    entries.push(entry);
                }
            }
        }
        Value::Object(categories)
    }

    fn unknown_message(&self, op: &str, action: Option<&str>) -> String {
        let specs = self.find(op, None);
        if specs.is_empty() {
            let mut ops: Vec<&str> = self.specs.iter().map(|s| s.op.as_str()).collect();
            ops.sort_unstable();
            ops.dedup();
            return format!("unknown op '{op}'; valid ops: {}", ops.join(", "));
        }
        let actions: Vec<&str> = specs.iter().filter_map(|s| s.action.as_deref()).collect();
        let actions = actions.join(", ");
        match action {
            Some(_) if actions.is_empty() => format!("op '{op}' takes no action"),
            Some(action) => {
                format!("unknown action '{action}' for op '{op}'; valid actions: {actions}")
            }
            None => format!("op '{op}' requires an action; valid actions: {actions}"),
        }
    }

    /// `invalid_params` output with this app's help hint and, when known, the op's schemas.
    fn invalid(
        &self,
        op_index: Option<usize>,
        op: &str,
        action: Option<&str>,
        message: String,
        spec: Option<&OpSpec>,
    ) -> ToolCallOutput {
        let app = &self.app;
        let hint = match spec {
            Some(spec) => {
                let mut args = json!({ "op": spec.op });
                if let Some(action) = &spec.action {
                    args["action"] = json!(action);
                }
                format!("Fix the request to match schema; {app}_help {args} has a full example.")
            }
            None => format!("Call {app}_help without arguments to list ops and actions."),
        };
        let schema = spec.map(|spec| {
            json!({
                "root_requirements": spec.root_requirements,
                "params_schema": spec.params_schema,
            })
        });
        invalid_op_params_error(op_index, op, action, message, hint, schema)
    }
}

/// Tool error (`isError: true`, code `invalid_params`) that tells the agent how to fix its request.
pub fn invalid_op_params_error(
    op_index: Option<usize>,
    op: &str,
    action: Option<&str>,
    message: impl Into<String>,
    hint: impl Into<String>,
    schema: Option<Value>,
) -> ToolCallOutput {
    let (message, hint) = (message.into(), hint.into());
    op_error_output(
        "invalid_params",
        op_index,
        op,
        action,
        message,
        hint,
        schema,
    )
}

/// Tool error (`isError: true`, code `op_failed`) for a valid request that failed while running.
pub fn op_failed_error(
    op_index: Option<usize>,
    op: &str,
    action: Option<&str>,
    message: impl Into<String>,
    hint: impl Into<String>,
    schema: Option<Value>,
) -> ToolCallOutput {
    let (message, hint) = (message.into(), hint.into());
    op_error_output("op_failed", op_index, op, action, message, hint, schema)
}

fn op_error_output(
    code: &str,
    op_index: Option<usize>,
    op: &str,
    action: Option<&str>,
    message: String,
    hint: String,
    schema: Option<Value>,
) -> ToolCallOutput {
    let mut error = json!({ "code": code, "op": op, "message": message, "hint": hint });
    if let Some(op_index) = op_index {
        error["op_index"] = json!(op_index);
    }
    if let Some(action) = action {
        error["action"] = json!(action);
    }
    if let Some(schema) = schema {
        error["schema"] = schema;
    }
    structured(json!({ "ok": false, "error": error })).with_error(true)
}

/// `ToolCallOutput::json_structured` for a payload that is already a `Value` and cannot fail.
fn structured(payload: Value) -> ToolCallOutput {
    ToolCallOutput::text(payload.to_string()).with_structured_content(payload)
}

/// Validates `value` against the JSON Schema subset used by [`OpSpec`]: `type` (one string),
/// `enum`, `const`, `properties`, `required`, `additionalProperties`, `items`, `anyOf`, `oneOf`, `not`,
/// and the `minimum`/`maximum`, `minLength`/`maxLength`, `minItems`/`maxItems` bounds.
fn check_value(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let schema = match schema {
        Value::Object(schema) => schema,
        Value::Bool(true) => return Ok(()),
        Value::Bool(false) => return Err(format!("{at}: not allowed")),
        _ => return Err(format!("{at}: schema must be a JSON object")),
    };

    if let Some(expected) = schema.get("type").and_then(Value::as_str) {
        let actual = match value {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(n) if n.is_f64() => "number",
            Value::Number(_) => "integer",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        if actual != expected && !(expected == "number" && actual == "integer") {
            return Err(format!("{at}: expected {expected}, got {actual}"));
        }
    }
    if let Some(options) = schema.get("enum").and_then(Value::as_array) {
        if !options.contains(value) {
            let options = json!(options);
            return Err(format!("{at}: {value} is not one of {options}"));
        }
    }
    if let Some(expected) = schema.get("const").filter(|expected| *expected != value) {
        return Err(format!("{at}: must be {expected}"));
    }

    let bounds = match value {
        Value::Number(n) => n.as_f64().map(|n| (n, "minimum", "maximum")),
        Value::String(s) => Some((s.chars().count() as f64, "minLength", "maxLength")),
        Value::Array(items) => Some((items.len() as f64, "minItems", "maxItems")),
        _ => None,
    };
    if let Some((size, min_key, max_key)) = bounds {
        let limit = |key: &str| schema.get(key).and_then(Value::as_f64);
        if let Some(min) = limit(min_key).filter(|min| size < *min) {
            return Err(format!("{at}: {size} is below {min_key} {min}"));
        }
        if let Some(max) = limit(max_key).filter(|max| size > *max) {
            return Err(format!("{at}: {size} is above {max_key} {max}"));
        }
    }

    if let (Value::Array(items), Some(item_schema)) = (value, schema.get("items")) {
        for (index, item) in items.iter().enumerate() {
            check_value(item_schema, item, &format!("{at}[{index}]"))?;
        }
    }
    if let Value::Object(object) = value {
        let required = schema.get("required").and_then(Value::as_array);
        for key in required.into_iter().flatten().filter_map(Value::as_str) {
            if !object.contains_key(key) {
                return Err(format!("{at}: missing required key '{key}'"));
            }
        }
        let properties = schema.get("properties").and_then(Value::as_object);
        for (key, item) in object {
            if let Some(property) = properties.and_then(|p| p.get(key)) {
                check_value(property, item, &format!("{at}.{key}"))?;
            } else if let Some(additional) = schema.get("additionalProperties") {
                if additional == &json!(false) {
                    let known: Vec<&str> = properties
                        .into_iter()
                        .flat_map(|p| p.keys().map(String::as_str))
                        .collect();
                    let known = known.join(", ");
                    return Err(format!("{at}: unknown key '{key}'; allowed keys: {known}"));
                }
                check_value(additional, item, &format!("{at}.{key}"))?;
            }
        }
    }

    for keyword in ["anyOf", "oneOf"] {
        let Some(branches) = schema.get(keyword).and_then(Value::as_array) else {
            continue;
        };
        let errors: Vec<String> = branches
            .iter()
            .filter_map(|branch| check_value(branch, value, at).err())
            .collect();
        let matched = branches.len() - errors.len();
        if matched == 0 {
            let errors = errors.join(" | ");
            return Err(format!("{at}: no {keyword} alternative matches ({errors})"));
        }
        if keyword == "oneOf" && matched > 1 {
            let branches = json!(branches);
            return Err(format!(
                "{at}: exactly one of these alternatives may match, but {matched} do: {branches}"
            ));
        }
    }
    if let Some(forbidden) = schema.get("not") {
        if check_value(forbidden, value, at).is_ok() {
            return Err(format!("{at}: must not match {forbidden}"));
        }
    }
    Ok(())
}

/// Checks tool definitions and op specs for MCP client portability and contract consistency.
///
/// Reports every problem, one per line: array-valued `"type"` (rejected by Gemini), names that are
/// not `snake_case`, tool schemas without `"additionalProperties": false`, read-only tools marked
/// destructive or confirm-gated, and examples that fail the catalog's own request validation or
/// the published `inputSchema` of the `<app>_inspect` / `<app>_edit` tool they call.
pub fn check_mcp_schema_portable(tools: &[McpToolDef], catalog: &OpCatalog) -> Result<(), String> {
    let mut problems = Vec::new();
    for tool in tools {
        let name = &tool.name;
        if !is_snake_case(name) {
            problems.push(format!("tool '{name}': name is not snake_case"));
        }
        if let Err(err) = validate_schema_additional_properties(&tool.input_schema) {
            problems.push(format!("tool '{name}': {err}"));
        }
        if has_array_type(&tool.input_schema) {
            problems.push(format!("tool '{name}': input_schema has an array \"type\""));
        }
        if tool.is_read_only() && (tool.annotations.destructive_hint || tool.requires_confirm) {
            problems.push(format!(
                "tool '{name}': read-only tool is marked destructive or requires confirm"
            ));
        }
    }
    for spec in catalog.specs() {
        let label = spec.label();
        if !is_snake_case(&spec.op) || spec.action.as_deref().is_some_and(|a| !is_snake_case(a)) {
            problems.push(format!("op '{label}': op/action is not snake_case"));
        }
        for (field, schema) in [
            ("root_requirements", &spec.root_requirements),
            ("params_schema", &spec.params_schema),
        ] {
            if has_array_type(schema) {
                problems.push(format!("op '{label}': {field} has an array \"type\""));
            }
        }
        let example = &spec.full_request_example;
        let (tool_name, resolved) = match spec.mode {
            OpMode::ReadOnly => (
                format!("{}_inspect", catalog.app),
                catalog.validate_inspect_request(example).map(|s| vec![s]),
            ),
            OpMode::BatchEdit | OpMode::StandaloneEdit => (
                format!("{}_edit", catalog.app),
                catalog.validate_edit_request(example),
            ),
        };
        match tools.iter().find(|tool| tool.name == tool_name) {
            None => problems.push(format!("op '{label}': missing tool '{tool_name}'")),
            Some(tool) => {
                if let Err(err) = check_value(&tool.input_schema, example, &tool_name) {
                    problems.push(format!("op '{label}': example violates inputSchema: {err}"));
                }
            }
        }
        match resolved {
            Err(output) => problems.push(format!("op '{label}': bad example: {}", output.text)),
            Ok(specs) if !specs.iter().any(|s| std::ptr::eq(*s, spec)) => {
                problems.push(format!("op '{label}': example calls a different op"));
            }
            Ok(_) => {}
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

/// Panicking form of [`check_mcp_schema_portable`] for app contract tests.
#[track_caller]
pub fn assert_mcp_schema_portable(tools: &[McpToolDef], catalog: &OpCatalog) {
    if let Err(problems) = check_mcp_schema_portable(tools, catalog) {
        panic!("MCP schema contract violations:\n{problems}");
    }
}

/// Asserts that `tools` is exactly `expected`, in any order, as
/// `(name, read_only_hint, destructive_hint, idempotent_hint, requires_confirm)`.
///
/// Reads [`McpToolDef`] directly because `tools/list` does not carry `requires_confirm`.
#[track_caller]
pub fn assert_tool_annotations_contract(
    tools: &[McpToolDef],
    expected: &[(&str, bool, bool, Option<bool>, bool)],
) {
    let mut actual: Vec<_> = tools
        .iter()
        .map(|tool| {
            let hints = &tool.annotations;
            (
                tool.name.as_str(),
                hints.read_only_hint,
                hints.destructive_hint,
                hints.idempotent_hint,
                tool.requires_confirm,
            )
        })
        .collect();
    let mut expected = expected.to_vec();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(
        actual, expected,
        "tool annotations differ from the contract"
    );
}

fn is_snake_case(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

fn has_array_type(schema: &Value) -> bool {
    match schema {
        Value::Object(map) => {
            map.get("type").is_some_and(Value::is_array) || map.values().any(has_array_type)
        }
        Value::Array(items) => items.iter().any(has_array_type),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::ToolAnnotations;

    fn path_root() -> Value {
        json!({
            "type": "object",
            "properties": { "path": { "type": "string", "minLength": 1 } },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    fn no_params() -> Value {
        json!({ "type": "object", "properties": {}, "additionalProperties": false })
    }

    fn sample_specs() -> Vec<OpSpec> {
        vec![
            OpSpec::new(
                "info",
                "read",
                "Show properties",
                OpMode::ReadOnly,
                path_root(),
                no_params(),
                json!({ "op": "info", "path": "a.xlsx" }),
            ),
            OpSpec::new(
                "functions",
                "read",
                "List functions",
                OpMode::ReadOnly,
                // `path` XOR `params.prefix`: declaring `params` lets the root schema see it.
                json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "params": { "type": "object" }
                    },
                    "additionalProperties": false,
                    "oneOf": [
                        { "required": ["path"] },
                        {
                            "properties": { "params": { "required": ["prefix"] } },
                            "required": ["params"]
                        }
                    ]
                }),
                json!({
                    "type": "object",
                    "properties": { "prefix": { "type": "string" } },
                    "additionalProperties": false
                }),
                json!({ "op": "functions", "params": { "prefix": "SU" } }),
            ),
            OpSpec::new(
                "table",
                "tables",
                "List tables",
                OpMode::ReadOnly,
                path_root(),
                no_params(),
                json!({ "op": "table", "action": "list", "path": "a.xlsx" }),
            )
            .with_action("list"),
            OpSpec::new(
                "table",
                "tables",
                "Create a table",
                OpMode::BatchEdit,
                path_root(),
                json!({
                    "type": "object",
                    "properties": { "range": { "type": "string" } },
                    "required": ["range"],
                    "additionalProperties": false
                }),
                json!({
                    "path": "a.xlsx",
                    "ops": [{ "op": "table", "action": "create", "params": { "range": "A1:B2" } }]
                }),
            )
            .with_action("create"),
            OpSpec::new(
                "table",
                "tables",
                "Delete a table",
                OpMode::BatchEdit,
                path_root(),
                no_params(),
                json!({ "path": "a.xlsx", "ops": [{ "op": "table", "action": "delete" }] }),
            )
            .with_action("delete"),
            OpSpec::new(
                "set",
                "cells",
                "Set cells",
                OpMode::BatchEdit,
                path_root(),
                json!({
                    "type": "object",
                    "properties": {
                        "cells": {
                            "type": "array",
                            "minItems": 1,
                            "items": {
                                "type": "object",
                                "properties": {
                                    "address": { "type": "string" },
                                    "value": { "anyOf": [
                                        { "type": "string" },
                                        { "type": "number" },
                                        { "type": "null" }
                                    ] }
                                },
                                "required": ["address", "value"],
                                "additionalProperties": false
                            }
                        }
                    },
                    "required": ["cells"],
                    "additionalProperties": false
                }),
                json!({
                    "path": "a.xlsx",
                    "ops": [{ "op": "set", "params": { "cells": [{ "address": "A1", "value": 1 }] } }]
                }),
            ),
            OpSpec::new(
                "index",
                "files",
                "Index a directory",
                OpMode::StandaloneEdit,
                json!({ "properties": { "dir": { "type": "string" } }, "required": ["dir"] }),
                no_params(),
                json!({ "dir": "docs", "ops": [{ "op": "index" }] }),
            ),
        ]
    }

    fn catalog() -> OpCatalog {
        OpCatalog::new("xlsx", sample_specs())
    }

    fn tools() -> Vec<McpToolDef> {
        let string = json!({ "type": "string" });
        let help = json!({
            "type": "object",
            "properties": { "op": string, "action": string },
            "additionalProperties": false
        });
        let inspect = json!({
            "type": "object",
            "properties": {
                "op": string,
                "action": string,
                "path": string,
                "dir": string,
                "params": { "type": "object" }
            },
            "required": ["op"],
            "additionalProperties": false
        });
        let edit = json!({
            "type": "object",
            "properties": {
                "path": string,
                "dir": string,
                "output_path": string,
                "ops": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "op": string,
                            "action": string,
                            "params": { "type": "object" }
                        },
                        "required": ["op"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["ops"],
            "additionalProperties": false
        });
        vec![
            McpToolDef::read_only("xlsx_help", "Help", help),
            McpToolDef::read_only("xlsx_inspect", "Inspect", inspect),
            McpToolDef::new(
                "xlsx_edit",
                "Edit",
                edit,
                ToolAnnotations::destructive().with_idempotent(false),
            ),
        ]
    }

    fn error(output: &ToolCallOutput) -> &Value {
        assert!(output.is_error);
        let payload = output.structured_content.as_ref().unwrap();
        assert_eq!(payload["ok"], false);
        assert_eq!(
            &serde_json::from_str::<Value>(&output.text).unwrap(),
            payload
        );
        &payload["error"]
    }

    fn edit_error(args: Value) -> Value {
        error(&catalog().validate_edit_request(&args).unwrap_err()).clone()
    }

    fn message(error: &Value) -> &str {
        error["message"].as_str().unwrap()
    }

    #[test]
    fn help_overview_groups_ops_by_category() {
        let output = catalog().help(None, None);
        assert!(!output.is_error);
        let payload = output.structured_content.unwrap();
        assert_eq!(
            payload["categories"]["tables"],
            json!([
                { "op": "table", "mode": "read_only", "summary": "List tables", "actions": ["list"] },
                {
                    "op": "table",
                    "mode": "batch_edit",
                    "summary": "Create a table; Delete a table",
                    "actions": ["create", "delete"]
                }
            ])
        );
        assert_eq!(
            payload["categories"]["files"],
            json!([{ "op": "index", "mode": "standalone_edit", "summary": "Index a directory" }])
        );
        assert!(payload["usage"].as_str().unwrap().contains("xlsx_help"));
        assert!(!output.text.contains("params_schema"));
    }

    #[test]
    fn help_returns_full_specs_for_op_and_action() {
        let catalog = catalog();
        let payload = catalog.help(Some("set"), None).structured_content.unwrap();
        let spec = catalog.find("set", None)[0];
        assert_eq!(payload["specs"].as_array().unwrap().len(), 1);
        assert_eq!(payload["specs"][0], json!(spec));
        assert_eq!(payload["specs"][0]["mode"], "batch_edit");
        assert!(payload["specs"][0].get("action").is_none());

        let all = catalog
            .help(Some("table"), None)
            .structured_content
            .unwrap();
        assert_eq!(all["specs"].as_array().unwrap().len(), 3);
        let one = catalog.help(Some("table"), Some("create"));
        let one = one.structured_content.unwrap();
        assert_eq!(one["specs"].as_array().unwrap().len(), 1);
        assert_eq!(one["specs"][0]["action"], "create");
    }

    #[test]
    fn help_recovers_from_unknown_op_and_action() {
        let output = catalog().help(Some("nope"), None);
        let err = error(&output);
        assert_eq!(err["code"], "invalid_params");
        assert!(message(err).contains("valid ops: functions, index, info, set, table"));
        assert!(err.get("op_index").is_none());

        let output = catalog().help(Some("table"), Some("nope"));
        let err = error(&output);
        assert_eq!(err["action"], "nope");
        assert!(message(err).contains("valid actions: list, create, delete"));

        let output = catalog().help(Some("set"), Some("nope"));
        assert!(message(error(&output)).contains("takes no action"));
    }

    #[test]
    fn inspect_validates_root_requirements_and_mode() {
        let catalog = catalog();
        let inspect = |args: Value| catalog.validate_inspect_request(&args);
        let fails = |args: Value, expected: &str| {
            let output = inspect(args.clone()).unwrap_err();
            let err = error(&output);
            assert!(message(err).contains(expected), "{args}: {err}");
            assert!(err.get("op_index").is_none());
        };

        assert_eq!(
            inspect(json!({ "op": "info", "path": "a" })).unwrap().op,
            "info"
        );
        let listed = inspect(json!({ "op": "table", "action": "list", "path": "a", "params": {} }));
        assert_eq!(listed.unwrap().action.as_deref(), Some("list"));

        fails(json!({ "op": "info" }), "missing required key 'path'");
        fails(json!({ "op": "info", "path": "" }), "below minLength 1");
        fails(
            json!({ "op": "info", "path": "a", "dir": "b" }),
            "unknown key 'dir'",
        );
        fails(json!({ "op": "table", "path": "a" }), "requires an action");
        fails(
            json!({ "op": "table", "action": 1, "path": "a" }),
            "'action' must be a string",
        );
        fails(json!({ "path": "a" }), "'op' must be a non-empty string");
        fails(json!({ "op": "set", "path": "a" }), "call xlsx_edit");
    }

    #[test]
    fn root_requirements_can_make_path_and_a_param_exclusive() {
        let catalog = catalog();
        let inspect = |args: Value| catalog.validate_inspect_request(&args);
        for args in [
            json!({ "op": "functions", "path": "a" }),
            json!({ "op": "functions", "path": "a", "params": {} }),
            json!({ "op": "functions", "params": { "prefix": "SU" } }),
        ] {
            assert_eq!(inspect(args).unwrap().op, "functions");
        }
        for (args, expected) in [
            (
                json!({ "op": "functions", "path": "a", "params": { "prefix": "SU" } }),
                "exactly one of these alternatives",
            ),
            (json!({ "op": "functions" }), "no oneOf alternative matches"),
            (
                json!({ "op": "functions", "params": {} }),
                "no oneOf alternative matches",
            ),
        ] {
            let output = inspect(args.clone()).unwrap_err();
            let err = error(&output);
            assert!(message(err).contains(expected), "{args}: {err}");
        }
    }

    #[test]
    fn edit_validates_items_and_reports_op_index() {
        let set = |cells: Value| json!({ "op": "set", "params": { "cells": cells } });
        let good = set(json!([{ "address": "A1", "value": null }]));
        let args = json!({ "path": "a", "ops": [good, { "op": "table", "action": "delete" }] });
        let catalog = catalog();
        let specs = catalog.validate_edit_request(&args).unwrap();
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[1].action.as_deref(), Some("delete"));

        for (bad, expected) in [
            (set(json!([])), "params.cells: 0 is below minItems 1"),
            (
                set(json!([{ "address": "A1", "value": 1 }, { "address": 2, "value": 1 }])),
                "params.cells[1].address: expected string, got integer",
            ),
            (
                set(json!([{ "address": "A1", "value": [] }])),
                "params.cells[0].value: no anyOf alternative matches",
            ),
            (
                json!({ "op": "set", "params": { "cell": [] } }),
                "missing required key 'cells'",
            ),
            (
                json!({ "op": "table", "action": "delete", "params": { "name": "T" } }),
                "unknown key 'name'",
            ),
            (
                json!({ "op": "set", "cells": [] }),
                "put it inside 'params'",
            ),
            (json!({ "op": "info" }), "call xlsx_inspect"),
            (json!("set"), "'op' must be a non-empty string"),
        ] {
            let err = edit_error(json!({ "path": "a", "ops": [good, bad] }));
            assert!(message(&err).contains(expected), "{err}");
            assert_eq!(err["op_index"], 1);
        }

        let err = edit_error(json!({ "ops": [good] }));
        assert!(message(&err).contains("missing required key 'path'"));
        assert_eq!(err["op_index"], 0);
        assert_eq!(err["schema"]["root_requirements"], path_root());
        for args in [json!({ "path": "a" }), json!({ "path": "a", "ops": [] })] {
            assert!(message(&edit_error(args)).contains("non-empty array"));
        }
    }

    #[test]
    fn standalone_edit_cannot_share_a_batch() {
        let index = json!({ "op": "index" });
        let alone = json!({ "dir": "docs", "ops": [index] });
        assert!(catalog().validate_edit_request(&alone).is_ok());

        let set = json!({ "op": "set", "params": { "cells": [{ "address": "A1", "value": 1 }] } });
        let mixed = json!({ "dir": "docs", "ops": [index, set] });
        let err = edit_error(mixed);
        assert_eq!(err["op_index"], 0);
        assert!(message(&err).contains("must be the only item in 'ops'"));
    }

    #[test]
    fn schema_subset_keywords() {
        for (schema, good, bad) in [
            (json!({ "type": "integer" }), json!(3), json!(3.5)),
            (json!({ "type": "number" }), json!(3), json!("3")),
            (json!({ "type": "boolean" }), json!(true), json!(null)),
            (json!({ "type": "null" }), json!(null), json!(false)),
            (json!({ "enum": ["a", 1] }), json!(1), json!("b")),
            (json!({ "const": true }), json!(true), json!(false)),
            (json!({ "minimum": 0, "maximum": 1 }), json!(0.5), json!(-1)),
            (json!({ "maximum": 1 }), json!(1), json!(2)),
            (json!({ "maxLength": 2 }), json!("가나"), json!("가나다")),
            (json!({ "maxItems": 1 }), json!([1]), json!([1, 2])),
            (
                json!({ "additionalProperties": { "type": "string" } }),
                json!({ "k": "v" }),
                json!({ "k": 1 }),
            ),
            (
                json!({ "not": { "required": ["a", "b"] } }),
                json!({ "a": 1 }),
                json!({ "a": 1, "b": 2 }),
            ),
        ] {
            assert_eq!(check_value(&schema, &good, "v"), Ok(()), "{schema}");
            assert!(check_value(&schema, &bad, "v").is_err(), "{schema}");
        }
    }

    #[test]
    fn op_errors_have_the_exact_payload_shape() {
        let schema = json!({ "type": "object" });
        let output =
            invalid_op_params_error(Some(2), "table", Some("list"), "bad", "fix", Some(schema));
        let payload = json!({
            "ok": false,
            "error": {
                "code": "invalid_params",
                "op_index": 2,
                "op": "table",
                "action": "list",
                "message": "bad",
                "hint": "fix",
                "schema": { "type": "object" }
            }
        });
        let expected = ToolCallOutput::json_structured(&payload)
            .unwrap()
            .with_error(true);
        assert_eq!(output, expected);

        let output = op_failed_error(None, "set", None, "boom", "retry", None);
        assert!(output.is_error);
        assert_eq!(
            output.structured_content,
            Some(json!({
                "ok": false,
                "error": { "code": "op_failed", "op": "set", "message": "boom", "hint": "retry" }
            }))
        );
    }

    #[test]
    fn portability_check_accepts_clean_and_reports_each_violation() {
        assert_mcp_schema_portable(&tools(), &catalog());

        let with_spec = |change: fn(&mut OpSpec)| {
            let mut specs = sample_specs();
            change(&mut specs[0]);
            check_mcp_schema_portable(&tools(), &OpCatalog::new("xlsx", specs)).unwrap_err()
        };
        let nullable = json!({ "properties": { "x": { "type": ["string", "null"] } } });
        let array_type = |spec: &mut OpSpec| {
            spec.params_schema = json!({ "properties": { "x": { "type": ["string", "null"] } } });
        };
        assert!(with_spec(array_type).contains("params_schema has an array \"type\""));
        assert!(
            with_spec(|s| s.root_requirements["anyOf"] = json!([{ "type": ["null"] }]))
                .contains("root_requirements has an array \"type\"")
        );
        assert!(with_spec(|s| s.op = "page-setup".into()).contains("not snake_case"));
        assert!(with_spec(|s| s.action = Some("List".into())).contains("not snake_case"));
        assert!(
            with_spec(|s| s.full_request_example = json!({ "op": "info" }))
                .contains("missing required key 'path'")
        );
        assert!(with_spec(|s| {
            s.full_request_example = json!({ "op": "functions", "params": { "prefix": "SU" } });
        })
        .contains("example calls a different op"));

        let mut bad_tools = tools();
        bad_tools[0].name = "xlsx-help".into();
        bad_tools[0].requires_confirm = true;
        bad_tools[2].input_schema = nullable;
        let problems = check_mcp_schema_portable(&bad_tools, &catalog()).unwrap_err();
        for expected in [
            "'xlsx-help': name is not snake_case",
            "'xlsx-help': read-only tool is marked destructive or requires confirm",
            "'xlsx_edit': inputSchema must declare",
            "'xlsx_edit': input_schema has an array \"type\"",
        ] {
            assert!(problems.contains(expected), "{expected}: {problems}");
        }
    }

    #[test]
    fn portability_check_validates_examples_against_the_published_tool_schema() {
        // The catalog accepts both examples; only the tools' inputSchema forbids the root key.
        let mut specs = sample_specs();
        specs[0].root_requirements["properties"]["sheet"] = json!({ "type": "string" });
        specs[0].full_request_example = json!({ "op": "info", "path": "a", "sheet": "S" });
        let index = specs.last_mut().unwrap();
        index.full_request_example =
            json!({ "dir": "docs", "recursive": true, "ops": [{ "op": "index" }] });
        let catalog = OpCatalog::new("xlsx", specs);
        let [info, .., index] = catalog.specs() else {
            unreachable!()
        };
        assert!(catalog
            .validate_inspect_request(&info.full_request_example)
            .is_ok());
        assert!(catalog
            .validate_edit_request(&index.full_request_example)
            .is_ok());

        let problems = check_mcp_schema_portable(&tools(), &catalog).unwrap_err();
        let problems: Vec<&str> = problems.lines().collect();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("op 'info'"));
        assert!(problems[0].contains("xlsx_inspect: unknown key 'sheet'"));
        assert!(problems[1].contains("op 'index'"));
        assert!(problems[1].contains("xlsx_edit: unknown key 'recursive'"));
    }

    #[test]
    fn portability_check_reports_missing_tools() {
        let problems = check_mcp_schema_portable(&tools()[..1], &catalog()).unwrap_err();
        assert_eq!(problems.lines().count(), catalog().specs().len());
        assert!(problems.contains("op 'info': missing tool 'xlsx_inspect'"));
        assert!(problems.contains("op 'table/create': missing tool 'xlsx_edit'"));
        assert!(problems.contains("op 'index': missing tool 'xlsx_edit'"));
    }

    #[test]
    fn annotations_contract_ignores_order() {
        assert_tool_annotations_contract(
            &tools(),
            &[
                ("xlsx_help", true, false, Some(true), false),
                ("xlsx_inspect", true, false, Some(true), false),
                ("xlsx_edit", false, true, Some(false), false),
            ],
        );
    }

    #[test]
    #[should_panic(expected = "tool annotations differ")]
    fn annotations_contract_catches_requires_confirm() {
        assert_tool_annotations_contract(
            &tools(),
            &[
                ("xlsx_help", true, false, Some(true), false),
                ("xlsx_inspect", true, false, Some(true), false),
                ("xlsx_edit", false, true, Some(false), true),
            ],
        );
    }
}
