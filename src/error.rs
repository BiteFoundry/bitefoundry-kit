//! Structured JSON API error responses and `Content-Type` validation.

use std::fmt;

use axum::{
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Inner `"error"` object inside [`ErrorEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// Wire JSON envelope emitted by [`ApiError`]:
/// `{"ok": false, "error": {"code": "...", "message": "..."}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub ok: bool,
    pub error: ErrorBody,
}

/// Structured HTTP error that renders as JSON with [`ErrorEnvelope`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    pub details: Option<Value>,
}

impl ApiError {
    /// Creates an [`ApiError`] with the given status, machine code, and human message.
    pub fn new(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            details: None,
        }
    }

    /// Attaches optional structured JSON details to this error.
    #[must_use]
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// `400 Bad Request` (`code = "bad_request"`).
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad_request", message)
    }

    /// `401 Unauthorized` (`code = "unauthorized"`).
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "unauthorized", message)
    }

    /// `403 Forbidden` (`code = "forbidden"`).
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    /// `404 Not Found` (`code = "not_found"`).
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    /// `409 Conflict` (`code = "conflict"`).
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }

    /// `415 Unsupported Media Type` (`code = "unsupported_media_type"`).
    pub fn unsupported_media_type(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            message,
        )
    }

    /// `500 Internal Server Error` (`code = "internal_error"`).
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
    }

    /// Converts this error into its serializable [`ErrorEnvelope`].
    pub fn into_envelope(self) -> ErrorEnvelope {
        ErrorEnvelope {
            ok: false,
            error: ErrorBody {
                code: self.code,
                message: self.message,
                details: self.details,
            },
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({}): {}", self.status, self.code, self.message)
    }
}

impl std::error::Error for ApiError {}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status;
        (status, Json(self.into_envelope())).into_response()
    }
}

/// Requires `Content-Type: application/json` (allowing parameters such as `; charset=utf-8`).
///
/// Rejects CORS "simple request" media types like `text/plain` or
/// `application/x-www-form-urlencoded` with `415 Unsupported Media Type`.
pub fn require_json_content_type(headers: &HeaderMap) -> Result<(), ApiError> {
    let media_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::trim)
        .unwrap_or("");
    if media_type.eq_ignore_ascii_case("application/json") {
        Ok(())
    } else {
        Err(ApiError::unsupported_media_type(
            "request body must be sent with Content-Type: application/json",
        ))
    }
}

/// Like [`require_json_content_type`], but allows empty or whitespace-only request bodies
/// without a `Content-Type` header.
pub fn require_json_content_type_for_body(
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), ApiError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(());
    }
    require_json_content_type(headers)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;
    use serde_json::json;

    use super::*;

    #[test]
    fn api_error_envelope_omits_none_details() {
        let err = ApiError::unauthorized("invalid token");
        let val = serde_json::to_value(err.into_envelope()).unwrap();
        assert_eq!(
            val,
            json!({
                "ok": false,
                "error": {
                    "code": "unauthorized",
                    "message": "invalid token"
                }
            })
        );
    }

    #[test]
    fn api_error_envelope_includes_some_details() {
        let err = ApiError::bad_request("invalid field").with_details(json!({ "field": "port" }));
        let val = serde_json::to_value(err.into_envelope()).unwrap();
        assert_eq!(
            val,
            json!({
                "ok": false,
                "error": {
                    "code": "bad_request",
                    "message": "invalid field",
                    "details": { "field": "port" }
                }
            })
        );
    }

    #[test]
    fn require_json_content_type_accepts_json_and_rejects_text_plain() {
        let mut headers = HeaderMap::new();
        assert_eq!(
            require_json_content_type(&headers).unwrap_err().status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );

        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
        assert_eq!(
            require_json_content_type(&headers).unwrap_err().status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );

        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("Application/JSON; charset=utf-8"),
        );
        assert!(require_json_content_type(&headers).is_ok());
    }

    #[test]
    fn require_json_content_type_for_body_allows_empty_body() {
        let headers = HeaderMap::new();
        assert!(require_json_content_type_for_body(&headers, b"").is_ok());
        assert!(require_json_content_type_for_body(&headers, b"   \n\t").is_ok());
        assert!(require_json_content_type_for_body(&headers, b"{}").is_err());
    }
}
