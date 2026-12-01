//! Typed JSON object argument extraction and validation for MCP tool calls.

use serde_json::{Map, Value};

use crate::error::McpError;

/// Validated view over a JSON object passed as MCP tool `arguments`.
#[derive(Debug, Clone, Copy)]
pub struct Args<'a> {
    map: &'a Map<String, Value>,
}

impl<'a> Args<'a> {
    /// Wraps `value` after verifying it is a JSON object.
    pub fn new(value: &'a Value) -> Result<Self, McpError> {
        let map = value
            .as_object()
            .ok_or_else(|| McpError::invalid_params("arguments must be a JSON object"))?;
        Ok(Self { map })
    }

    /// Returns the underlying JSON map.
    pub fn as_map(&self) -> &'a Map<String, Value> {
        self.map
    }

    /// Looks up a raw argument value by key.
    pub fn get(&self, key: &str) -> Option<&'a Value> {
        self.map.get(key)
    }

    /// Rejects any key present in the arguments object that is not listed in `allowed`.
    pub fn reject_unknown(&self, allowed: &[&str]) -> Result<(), McpError> {
        if let Some(key) = self.map.keys().find(|key| !allowed.contains(&key.as_str())) {
            return Err(McpError::invalid_params(format!(
                "unsupported argument: '{key}'"
            )));
        }
        Ok(())
    }

    /// Extracts an optional trimmed string (`None` when absent, `null`, or blank).
    pub fn optional_str(&self, key: &str) -> Result<Option<String>, McpError> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(trimmed.to_string()))
                }
            }
            Some(_) => Err(McpError::invalid_params(format!(
                "'{key}' must be a string"
            ))),
        }
    }

    /// Extracts a required non-empty trimmed string.
    pub fn required_str(&self, key: &str) -> Result<String, McpError> {
        match self.map.get(key) {
            None | Some(Value::Null) => Err(McpError::invalid_params(format!(
                "missing required argument: '{key}'"
            ))),
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    Err(McpError::invalid_params(format!(
                        "'{key}' must not be empty"
                    )))
                } else {
                    Ok(trimmed.to_string())
                }
            }
            Some(_) => Err(McpError::invalid_params(format!(
                "'{key}' must be a string"
            ))),
        }
    }

    /// Extracts a required string whose trimmed content is non-empty, preserving original
    /// formatting (such as leading markdown indentation or trailing newlines).
    pub fn required_text(&self, key: &str) -> Result<String, McpError> {
        match self.map.get(key) {
            None | Some(Value::Null) => Err(McpError::invalid_params(format!(
                "missing required argument: '{key}'"
            ))),
            Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.clone()),
            Some(Value::String(_)) => Err(McpError::invalid_params(format!(
                "'{key}' must not be empty"
            ))),
            Some(_) => Err(McpError::invalid_params(format!(
                "'{key}' must be a string"
            ))),
        }
    }

    /// Extracts an optional raw string without trimming whitespace (`None` when absent or `null`).
    pub fn optional_text(&self, key: &str) -> Result<Option<String>, McpError> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(McpError::invalid_params(format!(
                "'{key}' must be a string"
            ))),
        }
    }

    /// Requires a literal JSON boolean `true` value (used for `"confirm": true` safety gates).
    pub fn required_true(&self, key: &str) -> Result<(), McpError> {
        match self.map.get(key) {
            Some(Value::Bool(true)) => Ok(()),
            Some(Value::Bool(false)) => {
                Err(McpError::invalid_params(format!("'{key}' must be true")))
            }
            None | Some(Value::Null) => Err(McpError::invalid_params(format!(
                "missing required argument: '{key}' (must be true)"
            ))),
            Some(_) => Err(McpError::invalid_params(format!(
                "'{key}' must be a boolean true"
            ))),
        }
    }

    /// Extracts an optional boolean (`None` when absent or `null`).
    pub fn optional_bool(&self, key: &str) -> Result<Option<bool>, McpError> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(McpError::invalid_params(format!(
                "'{key}' must be a boolean"
            ))),
        }
    }

    /// Extracts an optional unsigned 64-bit integer (`None` when absent or `null`).
    pub fn optional_u64(&self, key: &str) -> Result<Option<u64>, McpError> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v.as_u64().map(Some).ok_or_else(|| {
                McpError::invalid_params(format!("'{key}' must be a non-negative integer"))
            }),
        }
    }

    /// Extracts an optional signed 64-bit integer (`None` when absent or `null`).
    pub fn optional_i64(&self, key: &str) -> Result<Option<i64>, McpError> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_i64()
                .ok_or_else(|| McpError::invalid_params(format!("'{key}' must be an integer")))
                .map(Some),
        }
    }

    /// Extracts an optional `usize` (`None` when absent or `null`).
    pub fn optional_usize(&self, key: &str) -> Result<Option<usize>, McpError> {
        match self.optional_u64(key)? {
            None => Ok(None),
            Some(n) => usize::try_from(n)
                .map(Some)
                .map_err(|_| McpError::invalid_params(format!("'{key}' is out of range"))),
        }
    }

    /// Extracts an optional `usize` (falling back to `default`) and enforces `min..=max`.
    pub fn bounded_usize(
        &self,
        key: &str,
        default: usize,
        min: usize,
        max: usize,
    ) -> Result<usize, McpError> {
        let value = self.optional_usize(key)?.unwrap_or(default);
        if (min..=max).contains(&value) {
            Ok(value)
        } else {
            Err(McpError::invalid_params(format!(
                "'{key}' must be between {min} and {max}"
            )))
        }
    }

    /// Extracts an optional array of non-empty trimmed strings (`None` when absent or `null`).
    pub fn optional_str_array(&self, key: &str) -> Result<Option<Vec<String>>, McpError> {
        match self.map.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for (idx, item) in items.iter().enumerate() {
                    let s = item
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            McpError::invalid_params(format!(
                                "'{key}[{idx}]' must be a non-empty string"
                            ))
                        })?;
                    out.push(s.to_string());
                }
                Ok(Some(out))
            }
            Some(_) => Err(McpError::invalid_params(format!(
                "'{key}' must be an array of strings"
            ))),
        }
    }

    /// Extracts a required non-empty array of non-empty trimmed strings.
    pub fn required_str_array(&self, key: &str) -> Result<Vec<String>, McpError> {
        let items = self.optional_str_array(key)?.ok_or_else(|| {
            McpError::invalid_params(format!("missing required argument: '{key}'"))
        })?;
        if items.is_empty() {
            return Err(McpError::invalid_params(format!(
                "'{key}' must not be empty"
            )));
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rejects_non_object_and_unknown_keys() {
        assert!(Args::new(&json!("not-an-object")).is_err());
        assert!(Args::new(&json!([1, 2])).is_err());

        let v = json!({ "target": "chat:1", "typo": true });
        let args = Args::new(&v).unwrap();
        assert!(args.reject_unknown(&["target", "limit"]).is_err());
        assert!(args.reject_unknown(&["target", "typo"]).is_ok());
    }

    #[test]
    fn extracts_typed_primitives_and_bounds() {
        let v = json!({
            "id": "  abc-123  ",
            "markdown": "  # Indented\nbody",
            "confirm": true,
            "offline": false,
            "limit": 25,
            "offset": -4,
            "big": 9_000_000_000u64,
            "tags": [" alpha ", "beta"]
        });
        let args = Args::new(&v).unwrap();

        assert_eq!(args.required_str("id").unwrap(), "abc-123");
        assert_eq!(args.optional_str("missing").unwrap(), None);
        assert_eq!(
            args.required_text("markdown").unwrap(),
            "  # Indented\nbody"
        );
        assert!(args.required_true("confirm").is_ok());
        assert_eq!(args.optional_bool("offline").unwrap(), Some(false));
        assert_eq!(args.optional_usize("limit").unwrap(), Some(25));
        assert_eq!(args.bounded_usize("limit", 50, 1, 100).unwrap(), 25);
        assert_eq!(args.bounded_usize("absent", 50, 1, 100).unwrap(), 50);
        assert!(args.bounded_usize("limit", 50, 1, 10).is_err());
        assert_eq!(args.optional_i64("offset").unwrap(), Some(-4));
        assert!(args.optional_usize("offset").is_err());
        assert_eq!(args.optional_u64("big").unwrap(), Some(9_000_000_000));
        assert_eq!(
            args.required_str_array("tags").unwrap(),
            vec!["alpha".to_string(), "beta".to_string()]
        );
    }

    #[test]
    fn required_true_rejects_non_true_values() {
        for bad in [
            json!({}),
            json!({ "confirm": null }),
            json!({ "confirm": false }),
            json!({ "confirm": "true" }),
            json!({ "confirm": 1 }),
        ] {
            let args = Args::new(&bad).unwrap();
            assert!(args.required_true("confirm").is_err(), "accepted: {bad}");
        }
    }
}
