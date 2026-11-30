//! Router hardening helper, TCP listener binding, and graceful shutdown.

use std::{future::Future, net::SocketAddr, sync::Arc};

use axum::{middleware, Router};
use tokio::net::TcpListener;

use crate::{
    auth::{auth_middleware, AuthConfig},
    config::{validate_bind_and_auth, ServeAuth, ServeConfigError, ServeOptions},
    guard::{cors_layer, request_guard_middleware, RequestGuardConfig},
};

/// Combined request guard + authentication configuration applied by [`harden_router`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardenedServeConfig {
    pub guard: RequestGuardConfig,
    pub auth: AuthConfig,
}

impl HardenedServeConfig {
    /// Constructs a [`HardenedServeConfig`] from explicit guard and auth configs.
    pub fn new(guard: RequestGuardConfig, auth: AuthConfig) -> Self {
        Self { guard, auth }
    }

    /// Validates [`ServeOptions`] and derives the matching [`SocketAddr`] and [`HardenedServeConfig`].
    pub fn from_options(opts: &ServeOptions) -> Result<(SocketAddr, Self), ServeConfigError> {
        let (addr, auth) = validate_bind_and_auth(opts)?;
        let config = Self::from_validated(addr, auth, opts);
        Ok((addr, config))
    }

    /// Builds a [`HardenedServeConfig`] from an already-validated address and [`ServeAuth`].
    pub fn from_validated(addr: SocketAddr, auth: ServeAuth, opts: &ServeOptions) -> Self {
        let guard = RequestGuardConfig::new(
            addr.ip().is_loopback(),
            &opts.allowed_origins,
            opts.foreign_host_status,
        );
        let auth_cfg = AuthConfig::new(auth).with_accept_x_api_key(opts.accept_x_api_key);
        Self {
            guard,
            auth: auth_cfg,
        }
    }
}

/// Attaches the BiteFoundry security middleware stack onto `router` in deterministic order:
///
/// 1. **Outermost**: [`request_guard_middleware`] — rejects foreign `Host` (DNS rebinding),
///    foreign `Origin`, and `Sec-Fetch-Site: cross-site` before CORS or auth inspect the request.
/// 2. **Middle**: [`cors_layer`] — answers allowed-origin preflight `OPTIONS` requests and
///    attaches exact `Access-Control-Allow-Origin` headers to both `2xx` and `401` responses.
/// 3. **Innermost**: [`auth_middleware`] — validates constant-time Bearer / optional `x-api-key`
///    credentials while exempting `OPTIONS` and configured health paths.
pub fn harden_router(router: Router, config: &HardenedServeConfig) -> Router {
    let auth_state = Arc::new(config.auth.clone());
    let guard_state = Arc::new(config.guard.clone());
    let cors = cors_layer(&config.guard.allowed_origins);

    router
        .layer(middleware::from_fn_with_state(auth_state, auth_middleware))
        .layer(cors)
        .layer(middleware::from_fn_with_state(
            guard_state,
            request_guard_middleware,
        ))
}

/// Errors produced when configuring, binding, or running a hardened HTTP server.
#[derive(Debug, thiserror::Error)]
pub enum ServeError {
    #[error(transparent)]
    Config(#[from] ServeConfigError),
    #[error("failed to bind TCP listener on {addr}: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },
    #[error("HTTP server error: {0}")]
    Serve(#[source] std::io::Error),
}

/// A hardened Axum server that is already bound to a local [`TcpListener`].
///
/// Inspect [`BoundServer::local_addr`] and [`BoundServer::auth`] (for example, to log the
/// resolved ephemeral port and one-time generated Bearer token), then call
/// [`BoundServer::serve`] to run until `Ctrl+C` or `SIGTERM`.
#[derive(Debug)]
pub struct BoundServer {
    listener: TcpListener,
    local_addr: SocketAddr,
    auth: ServeAuth,
    router: Router,
}

impl BoundServer {
    /// Returns the actual bound socket address (useful when `opts.port == 0`).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Returns the resolved [`ServeAuth`] policy (explicit token, generated token, or keyless).
    pub fn auth(&self) -> &ServeAuth {
        &self.auth
    }

    /// Serves requests until `Ctrl+C` (all platforms) or `SIGTERM` (Unix) triggers graceful shutdown.
    pub async fn serve(self) -> Result<(), ServeError> {
        self.serve_with_shutdown(shutdown_signal()).await
    }

    /// Serves requests until the provided `signal` future resolves, then shuts down gracefully.
    pub async fn serve_with_shutdown<F>(self, signal: F) -> Result<(), ServeError>
    where
        F: Future<Output = ()> + Send + 'static,
    {
        axum::serve(self.listener, self.router)
            .with_graceful_shutdown(signal)
            .await
            .map_err(ServeError::Serve)
    }
}

/// Validates `opts`, hardens `router` with [`harden_router`], and binds a [`TcpListener`],
/// returning a [`BoundServer`] ready to serve with graceful `Ctrl+C` / `SIGTERM` shutdown.
pub async fn bind_and_serve(
    router: Router,
    opts: &ServeOptions,
) -> Result<BoundServer, ServeError> {
    let (addr, config) = HardenedServeConfig::from_options(opts)?;
    let auth = config.auth.auth.clone();
    let hardened = harden_router(router, &config);

    let listener = TcpListener::bind(addr)
        .await
        .map_err(|source| ServeError::Bind { addr, source })?;
    let local_addr = listener
        .local_addr()
        .map_err(|source| ServeError::Bind { addr, source })?;

    Ok(BoundServer {
        listener,
        local_addr,
        auth,
        router: hardened,
    })
}

/// Future that completes on `Ctrl+C` (all platforms) or `SIGTERM` (Unix).
pub async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}
