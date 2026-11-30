//! Hardened loopback-first Axum (`0.8`) HTTP server security middleware for BiteFoundry apps.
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

#![forbid(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

pub mod auth;
pub mod config;
pub mod error;
pub mod guard;
pub mod server;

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
pub use server::{
    bind_and_serve, harden_router, shutdown_signal, BoundServer, HardenedServeConfig, ServeError,
};
