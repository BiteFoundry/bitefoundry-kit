//! Error types for the `bitefoundry-mcp` stdio JSON-RPC 2.0 framework.

use thiserror::Error;

/// Result alias for `bitefoundry-mcp` operations.
pub type McpResult<T> = std::result::Result<T, McpError>;

/// Errors produced by MCP argument validation, policy guards, handlers, and stdio transport.
#[derive(Debug, Error)]
pub enum McpError {
    /// Caller supplied invalid, missing, out-of-range, or unknown tool parameters.
    #[error("invalid params: {0}")]
    InvalidParams(String),

    /// Caller invoked a tool name that is not registered on the server.
    #[error("unknown tool: {0}")]
    UnknownTool(String),

    /// Write or destructive tool rejected because the server is running in `--read-only` mode.
    #[error("tool '{0}' is blocked because the MCP server is running in --read-only mode")]
    ReadOnlyBlocked(String),

    /// Destructive tool rejected because arguments did not include literal `"confirm": true`.
    #[error("destructive tool '{0}' requires explicit confirmation: pass {{\"confirm\": true}}")]
    ConfirmationRequired(String),

    /// Internal server or backend failure.
    #[error("internal error: {0}")]
    Internal(String),

    /// Tool failure with a machine-readable code and a human-readable message.
    #[error("{message}")]
    Coded { code: String, message: String },

    /// Underlying asynchronous I/O error on the stdio transport.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl McpError {
    /// Constructs [`McpError::InvalidParams`].
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::InvalidParams(message.into())
    }

    /// Constructs [`McpError::UnknownTool`].
    pub fn unknown_tool(name: impl Into<String>) -> Self {
        Self::UnknownTool(name.into())
    }

    /// Constructs [`McpError::ReadOnlyBlocked`].
    pub fn read_only_blocked(name: impl Into<String>) -> Self {
        Self::ReadOnlyBlocked(name.into())
    }

    /// Constructs [`McpError::ConfirmationRequired`].
    pub fn confirmation_required(name: impl Into<String>) -> Self {
        Self::ConfirmationRequired(name.into())
    }

    /// Constructs [`McpError::Internal`].
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    /// Constructs [`McpError::Coded`].
    pub fn coded(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Coded {
            code: code.into(),
            message: message.into(),
        }
    }
}
