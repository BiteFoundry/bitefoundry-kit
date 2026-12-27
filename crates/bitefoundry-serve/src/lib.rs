//! Hardened loopback-first Axum (`0.8`) HTTP server security middleware for BiteFoundry apps.
//!
//! The opt-in `mcp` feature adds [`mcp_router`], a stateless Streamable HTTP `POST /mcp`
//! transport for `bitefoundry-mcp` handlers.
//!
//! [`studio_bridge`] lets agents of the same OS user read the selection of a running Studio TUI and
//! navigate it.
//!
//! # Example
//!
//! ```rust
//! use axum::{routing::get, Router};
//! use bitefoundry_serve::{harden_router, HardenedServeConfig, ServeOptions};
//!
//! let opts = ServeOptions::loopback(8788);
//! let (_addr, config) = HardenedServeConfig::from_options(&opts).expect("valid loopback config");
//! let router = Router::new()
//!     .route("/health", get(|| async { "ok" }))
//!     .route("/v1/ping", get(|| async { "pong" }));
//! let _hardened = harden_router(router, &config);
//! ```
//!
//! ## Host and Origin guards
//!
//! ```rust
//! use bitefoundry_serve::{is_loopback_host_header, normalize_origin, origin_allowed};
//!
//! assert!(is_loopback_host_header("127.0.0.1:8788"));
//! assert!(!is_loopback_host_header("127.0.0.1.evil.com"));
//! let allowed = vec!["http://localhost:3000".to_string()];
//! assert_eq!(normalize_origin("HTTP://LOCALHOST:3000/"), Some("http://localhost:3000".to_string()));
//! assert!(origin_allowed("http://localhost:3000", &allowed));
//! assert!(!origin_allowed("https://evil.example", &allowed));
//! ```

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod auth;
pub mod config;
pub mod error;
pub mod guard;
#[cfg(feature = "mcp")]
pub mod mcp;
pub mod server;
pub mod studio_bridge;

pub use auth::{auth_middleware, constant_time_eq, AuthConfig};
pub use config::{
    generate_session_token, validate_bind_and_auth, ServeAuth, ServeConfigError, ServeOptions,
    DEFAULT_BIND,
};
pub use error::{
    require_json_content_type, require_json_content_type_for_body, ApiError, ErrorBody,
    ErrorEnvelope,
};
pub use guard::{
    cors_layer, is_loopback_host_header, normalize_origin, origin_allowed,
    request_guard_middleware, RequestGuardConfig,
};
#[cfg(feature = "mcp")]
pub use mcp::{default_http_mcp_config, mcp_router};
pub use server::{
    bind_and_serve, harden_router, shutdown_signal, BoundServer, HardenedServeConfig, ServeError,
};
