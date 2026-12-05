//! Outbound TLS extra-CA trust loading, `doctor` diagnostics, and unknown-issuer hints.
//!
//! Designed for BiteFoundry CLI/TUI/MCP apps running behind TLS-inspecting corporate proxies.
//! Clients trust the bundled Mozilla roots and the operating system trust store (via reqwest's
//! `rustls-tls` + `rustls-tls-native-roots` features), plus any additional PEM root CAs configured
//! through environment variables:
//!
//! - App-specific `*_EXTRA_CA_PEM` variables (required if set): accept either a filesystem path to
//!   a PEM bundle or inline PEM text containing `-----BEGIN CERTIFICATE-----`. Failure to load a
//!   required variable returns an error rather than silently ignoring it.
//! - Shared ambient variables (`SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`): honoured on a best-effort
//!   basis as PEM file paths. Unreadable or unusable files are recorded in [`CaReport`] and
//!   skipped with a one-time warning on stderr (never stdout, preserving MCP stdio framing).
//!
//! Individual certificates within a bundle are validated against `rustls::RootCertStore` before
//! being added to `reqwest::ClientBuilder`, so a single malformed or non-trust-anchor certificate
//! in an OS-exported bundle is skipped with a warning instead of failing the entire HTTP client.
//!
//! Certificate verification is never disabled.

use std::{
    collections::HashSet,
    error::Error as StdError,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

use anyhow::{anyhow, Context, Result};
use rustls::pki_types::{pem::PemObject, CertificateDer};
use serde::Serialize;

/// Shared ambient environment variables read as best-effort PEM file paths.
pub const SHARED_CA_ENV_VARS: [&str; 2] = ["SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS"];

/// Stable prefix included in [`tls_trust_hint`] so callers can map unknown-issuer errors to a
/// structured error code (e.g. `tls_untrusted_certificate`).
pub const TLS_UNTRUSTED_MARKER: &str = "TLS certificate was not trusted";

/// Configuration describing which environment variables supply extra PEM root CA certificates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraCaConfig {
    /// App-specific environment variables (checked in order; required if set and non-empty).
    /// Values may be either a file path or inline PEM text (`-----BEGIN CERTIFICATE-----`).
    pub app_env_vars: Vec<String>,
    /// Shared ambient environment variables (checked in order; best-effort file paths).
    pub shared_env_vars: Vec<String>,
    /// Optional `User-Agent` applied by [`client_builder`] and [`client_builder_with`].
    pub user_agent: Option<String>,
}

impl ExtraCaConfig {
    /// Creates an [`ExtraCaConfig`] for a single app-specific environment variable (e.g.
    /// `"TEAMS_EXTRA_CA_PEM"`) with [`SHARED_CA_ENV_VARS`] as best-effort fallbacks.
    pub fn new(app_env_var: impl Into<String>) -> Self {
        Self::with_app_env_vars([app_env_var])
    }

    /// Creates an [`ExtraCaConfig`] for one or more app-specific environment variables (e.g.
    /// `["SHAREPOINT_EXTRA_CA_PEM", "ONEDRIVE_EXTRA_CA_PEM"]`) with [`SHARED_CA_ENV_VARS`] as
    /// best-effort fallbacks.
    pub fn with_app_env_vars(vars: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            app_env_vars: vars.into_iter().map(Into::into).collect(),
            shared_env_vars: SHARED_CA_ENV_VARS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            user_agent: None,
        }
    }

    /// Overrides the shared fallback environment variables.
    pub fn with_shared_env_vars(
        mut self,
        vars: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.shared_env_vars = vars.into_iter().map(Into::into).collect();
        self
    }

    /// Sets the `User-Agent` header applied by [`client_builder`] and [`client_builder_with`].
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = Some(user_agent.into());
        self
    }

    /// Returns the primary app-specific environment variable name (used in user-facing hints).
    pub fn primary_env_var(&self) -> &str {
        self.app_env_vars
            .first()
            .map(String::as_str)
            .unwrap_or("EXTRA_CA_PEM")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CaOrigin {
    Inline(String),
    File(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CaSource {
    env_var: String,
    origin: CaOrigin,
    required: bool,
}

impl CaSource {
    fn describe(&self) -> String {
        match &self.origin {
            CaOrigin::Inline(_) => "inline PEM".to_string(),
            CaOrigin::File(path) => path.display().to_string(),
        }
    }
}

/// Diagnostic summary for one configured CA environment variable (suitable for `doctor`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CaReport {
    /// Environment variable name (e.g. `"NOTION_EXTRA_CA_PEM"` or `"SSL_CERT_FILE"`).
    pub env_var: String,
    /// File path or `"inline PEM"`.
    pub source: String,
    /// `true` for app-specific variables; `false` for shared ambient fallbacks.
    pub required: bool,
    /// Number of usable root certificates loaded from this source.
    pub loaded_certs: usize,
    /// Number of malformed or non-trust-anchor certificates skipped from this source.
    pub skipped_certs: usize,
    /// Non-fatal warnings encountered while loading this source.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Loaded extra root certificates together with per-source diagnostic reports.
#[derive(Debug, Clone, Default)]
pub struct LoadedExtraCas {
    certs_der: Vec<CertificateDer<'static>>,
    /// Per-environment-variable diagnostic reports in precedence order.
    pub reports: Vec<CaReport>,
    /// Flattened process-level warnings produced while loading sources.
    pub warnings: Vec<String>,
}

impl LoadedExtraCas {
    /// Raw DER-encoded certificates validated as usable `rustls` trust anchors.
    pub fn certs_der(&self) -> &[CertificateDer<'static>] {
        &self.certs_der
    }

    /// Total number of usable root certificates loaded across all sources.
    pub fn cert_count(&self) -> usize {
        self.certs_der.len()
    }

    /// Returns `true` when no extra certificates were loaded.
    pub fn is_empty(&self) -> bool {
        self.certs_der.is_empty()
    }

    /// Adds every loaded extra root certificate to `builder`.
    pub fn apply_to_builder(
        &self,
        mut builder: reqwest::ClientBuilder,
    ) -> Result<reqwest::ClientBuilder> {
        for der in &self.certs_der {
            let cert = reqwest::Certificate::from_der(der.as_ref())
                .context("failed to convert validated DER certificate for reqwest")?;
            builder = builder.add_root_certificate(cert);
        }
        Ok(builder)
    }
}

fn looks_like_inline_pem(value: &str) -> bool {
    value.starts_with("-----BEGIN") || value.contains("-----BEGIN CERTIFICATE-----")
}

fn resolve_sources(cfg: &ExtraCaConfig, lookup: &impl Fn(&str) -> Option<String>) -> Vec<CaSource> {
    let mut sources = Vec::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();

    let vars = cfg
        .app_env_vars
        .iter()
        .map(|var| (var.as_str(), true))
        .chain(cfg.shared_env_vars.iter().map(|var| (var.as_str(), false)));

    for (env_var, required) in vars {
        let Some(raw) = lookup(env_var) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let origin = if required && looks_like_inline_pem(trimmed) {
            CaOrigin::Inline(trimmed.to_string())
        } else {
            let path = PathBuf::from(trimmed);
            if !seen_paths.insert(path.clone()) {
                continue;
            }
            CaOrigin::File(path)
        };
        sources.push(CaSource {
            env_var: env_var.to_string(),
            origin,
            required,
        });
    }

    sources
}

struct ParsedBundle {
    usable: Vec<CertificateDer<'static>>,
    skipped: usize,
    item_warnings: Vec<String>,
}

fn read_and_validate_source(source: &CaSource) -> std::result::Result<ParsedBundle, String> {
    let pem_bytes = match &source.origin {
        CaOrigin::Inline(text) => text.as_bytes().to_vec(),
        CaOrigin::File(path) => {
            std::fs::read(path).map_err(|err| format!("cannot read file: {err}"))?
        }
    };

    let mut usable = Vec::new();
    let mut skipped = 0usize;
    let mut item_warnings = Vec::new();
    let mut index = 0usize;

    // Validate each certificate against `rustls::RootCertStore` individually so one unusable
    // certificate in a multi-cert bundle is skipped rather than crashing the entire HTTP client.
    for item in CertificateDer::pem_slice_iter(&pem_bytes) {
        index += 1;
        match item {
            Ok(der) => {
                if let Err(err) = rustls::RootCertStore::empty().add(der.clone()) {
                    skipped += 1;
                    item_warnings.push(format!(
                        "skipped unusable certificate #{index} in {} ({}): {err}",
                        source.env_var,
                        source.describe()
                    ));
                } else {
                    usable.push(der);
                }
            }
            Err(err) => {
                skipped += 1;
                item_warnings.push(format!(
                    "skipped malformed PEM block #{index} in {} ({}): {err}",
                    source.env_var,
                    source.describe()
                ));
                break;
            }
        }
    }

    if usable.is_empty() {
        if skipped > 0 {
            return Err(format!(
                "none of its {skipped} certificate(s) can be used as a trust root"
            ));
        }
        return Err("no PEM certificates found".to_string());
    }

    Ok(ParsedBundle {
        usable,
        skipped,
        item_warnings,
    })
}

/// Loads extra root CA certificates using an explicit environment-lookup function without writing
/// warnings to stderr. Useful for deterministic unit tests and diagnostic inspection.
pub fn load_extra_cas_with(
    cfg: &ExtraCaConfig,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<LoadedExtraCas> {
    let mut loaded = LoadedExtraCas::default();

    for source in resolve_sources(cfg, &lookup) {
        let mut report = CaReport {
            env_var: source.env_var.clone(),
            source: source.describe(),
            required: source.required,
            loaded_certs: 0,
            skipped_certs: 0,
            warnings: Vec::new(),
        };

        match read_and_validate_source(&source) {
            Ok(bundle) => {
                report.loaded_certs = bundle.usable.len();
                report.skipped_certs = bundle.skipped;
                for warning in bundle.item_warnings {
                    loaded.warnings.push(warning.clone());
                    report.warnings.push(warning);
                }
                loaded.certs_der.extend(bundle.usable);
            }
            Err(reason) if source.required => {
                return Err(anyhow!(
                    "{} ({}) could not be loaded as a PEM certificate bundle: {reason}",
                    source.env_var,
                    source.describe()
                ));
            }
            Err(reason) => {
                let warning = format!(
                    "warning: ignoring {} ({}): {reason}",
                    source.env_var,
                    source.describe()
                );
                loaded.warnings.push(warning.clone());
                report.warnings.push(warning);
            }
        }

        loaded.reports.push(report);
    }

    Ok(loaded)
}

/// Emits each distinct warning line at most once per process to stderr (never stdout).
fn warn_once(message: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let seen = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    if seen
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(message.to_string())
    {
        eprintln!("{message}");
    }
}

/// Loads extra root CA certificates from the process environment, emitting any non-fatal warnings
/// once per process on stderr.
pub fn load_extra_cas(cfg: &ExtraCaConfig) -> Result<LoadedExtraCas> {
    let loaded = load_extra_cas_with(cfg, |name| std::env::var(name).ok())?;
    for warning in &loaded.warnings {
        warn_once(warning);
    }
    Ok(loaded)
}

/// Inspects the configured extra CA sources in the process environment and returns [`CaReport`]
/// entries suitable for `doctor` output.
pub fn inspect_extra_cas(cfg: &ExtraCaConfig) -> Result<Vec<CaReport>> {
    Ok(load_extra_cas_with(cfg, |name| std::env::var(name).ok())?.reports)
}

/// Native OS root certificates, loaded once per process instead of on every client build.
static NATIVE_ROOTS: OnceLock<Vec<reqwest::Certificate>> = OnceLock::new();

fn native_roots() -> &'static [reqwest::Certificate] {
    NATIVE_ROOTS.get_or_init(|| {
        rustls_native_certs::load_native_certs()
            .certs
            .into_iter()
            .filter(|der| rustls::RootCertStore::empty().add(der.clone()).is_ok())
            .filter_map(|der| reqwest::Certificate::from_der(der.as_ref()).ok())
            .collect()
    })
}

/// Replaces reqwest's per-build native root loading with the per-process cache (bundled Mozilla
/// roots stay built in).
fn with_cached_native_roots(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    native_roots()
        .iter()
        .fold(builder.tls_built_in_native_certs(false), |builder, cert| {
            builder.add_root_certificate(cert.clone())
        })
}

/// Applies the cached OS roots and all configured extra root CA certificates from the process
/// environment to an existing [`reqwest::ClientBuilder`].
pub fn apply_extra_ca_to_builder(
    builder: reqwest::ClientBuilder,
    cfg: &ExtraCaConfig,
) -> Result<reqwest::ClientBuilder> {
    let builder = with_cached_native_roots(builder);
    let loaded = load_extra_cas(cfg)?;
    loaded.apply_to_builder(builder)
}

/// Creates a [`reqwest::ClientBuilder`] trusting OS roots, bundled Mozilla roots, and all extra
/// root CAs configured via `cfg` (plus `cfg.user_agent` if provided).
pub fn client_builder(cfg: &ExtraCaConfig) -> Result<reqwest::ClientBuilder> {
    let mut builder = reqwest::Client::builder();
    if let Some(ref ua) = cfg.user_agent {
        builder = builder.user_agent(ua.as_str());
    }
    apply_extra_ca_to_builder(builder, cfg)
}

/// Testable variant of [`client_builder`] that reads environment variables from `lookup` and
/// returns both the configured [`reqwest::ClientBuilder`] and diagnostic [`CaReport`]s.
pub fn client_builder_with(
    cfg: &ExtraCaConfig,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<(reqwest::ClientBuilder, Vec<CaReport>)> {
    let loaded = load_extra_cas_with(cfg, lookup)?;
    let mut builder = reqwest::Client::builder();
    if let Some(ref ua) = cfg.user_agent {
        builder = builder.user_agent(ua.as_str());
    }
    let builder = loaded.apply_to_builder(with_cached_native_roots(builder))?;
    Ok((builder, loaded.reports))
}

/// Builds a [`rustls::ClientConfig`] for WebSocket clients (e.g. `tokio-tungstenite`) trusting
/// native OS roots, bundled Mozilla roots (`webpki-roots`), and any extra CAs from `cfg`.
#[cfg(feature = "tls-ws")]
pub fn websocket_tls_config(cfg: &ExtraCaConfig) -> Result<rustls::ClientConfig> {
    let loaded = load_extra_cas(cfg)?;
    build_websocket_tls_config(&loaded)
}

/// Testable variant of [`websocket_tls_config`] accepting an explicit environment-lookup closure.
#[cfg(feature = "tls-ws")]
pub fn websocket_tls_config_with(
    cfg: &ExtraCaConfig,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<rustls::ClientConfig> {
    let loaded = load_extra_cas_with(cfg, lookup)?;
    build_websocket_tls_config(&loaded)
}

#[cfg(feature = "tls-ws")]
fn build_websocket_tls_config(loaded: &LoadedExtraCas) -> Result<rustls::ClientConfig> {
    use std::sync::Arc;

    let mut roots = rustls::RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for cert in loaded.certs_der() {
        roots
            .add(cert.clone())
            .context("failed to add validated extra CA certificate to WebSocket trust store")?;
    }

    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .context("failed to configure safe default TLS protocol versions")?
    .with_root_certificates(roots)
    .with_no_client_auth();

    Ok(config)
}

fn is_unknown_issuer_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("unknownissuer")
        || lower.contains("unknown issuer")
        || lower.contains("self-signed certificate")
        || lower.contains("self signed certificate")
        || lower.contains("unable to get local issuer certificate")
}

fn matches_rustls_unknown_issuer(err: &(dyn StdError + 'static)) -> bool {
    if matches!(
        err.downcast_ref::<rustls::Error>(),
        Some(rustls::Error::InvalidCertificate(
            rustls::CertificateError::UnknownIssuer
        ))
    ) {
        return true;
    }

    // `hyper-rustls` wraps `rustls::Error` inside `std::io::Error`, whose `source()` skips the
    // inner boxed error directly.
    if let Some(inner) = err
        .downcast_ref::<std::io::Error>()
        .and_then(std::io::Error::get_ref)
    {
        if matches!(
            inner.downcast_ref::<rustls::Error>(),
            Some(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer
            ))
        ) {
            return true;
        }
    }

    false
}

/// Returns `true` when `err` or any error in its `source()` chain indicates that the peer
/// certificate's issuer is not trusted (typically a corporate TLS-inspecting proxy).
pub fn is_unknown_issuer(err: &(dyn StdError + 'static)) -> bool {
    let mut current = Some(err);
    while let Some(cause) = current {
        if matches_rustls_unknown_issuer(cause)
            || is_unknown_issuer_text(&cause.to_string())
            || is_unknown_issuer_text(&format!("{cause:?}"))
        {
            return true;
        }
        current = cause.source();
    }
    false
}

/// Convenience wrapper over [`is_unknown_issuer`] for [`anyhow::Error`].
pub fn is_unknown_issuer_anyhow(err: &anyhow::Error) -> bool {
    is_unknown_issuer(err.as_ref())
}

/// Formats an actionable recovery hint naming the app's `*_EXTRA_CA_PEM` environment variable.
pub fn tls_trust_hint(env_var_name: &str) -> String {
    format!(
        "{TLS_UNTRUSTED_MARKER} (unknown issuer). If your network inspects HTTPS (corporate proxy), \
         export the proxy's root CA as PEM and set {env_var_name}=<path-to-ca.pem> \
         (SSL_CERT_FILE and NODE_EXTRA_CA_CERTS are also honoured), then retry."
    )
}

/// Attaches [`tls_trust_hint`] as context if `err` is caused by an untrusted certificate issuer,
/// preserving the original error chain underneath.
pub fn annotate_tls_error(err: anyhow::Error, env_var_name: &str) -> anyhow::Error {
    if is_unknown_issuer_anyhow(&err) {
        err.context(tls_trust_hint(env_var_name))
    } else {
        err
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    // Self-signed test root CAs (public certificates only, valid until 2126).
    const TEST_ROOT_A: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBmTCCAT+gAwIBAgIUQASxcLqbTK53zimIfCDkEgcQVVYwCgYIKoZIzj0EAwIw\n\
ITEfMB0GA1UEAwwWbm90aW9uLWNsaSB0ZXN0IHJvb3QgQTAgFw0yNjExMjMwNzQ5\n\
MjBaGA8yMTI2MTAzMDA3NDkyMFowITEfMB0GA1UEAwwWbm90aW9uLWNsaSB0ZXN0\n\
IHJvb3QgQTBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABJTdKJFfrlLddi2yoryy\n\
f4LZfwrYvGwq/ggIi8Js817u4wWu+UNALkBzVcSSVuGY6yrZ9Ja5879mvyqTB89t\n\
RrijUzBRMB0GA1UdDgQWBBSm/pSbv10mVdLRjg4CG+j5RVyYIjAfBgNVHSMEGDAW\n\
gBSm/pSbv10mVdLRjg4CG+j5RVyYIjAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49\n\
BAMCA0gAMEUCIQDHR+HQTfDha4hKFHoAVWqy6mocd+7KS0t6LX1rBFnx1AIgNSaa\n\
Lenw0Rn7IX0blcdybNoeWcybVI6xMmOqIP+PSZ0=\n\
-----END CERTIFICATE-----\n";

    const TEST_ROOT_B: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBmDCCAT+gAwIBAgIUM0VSwYfItuHvPQR+VnOEHJeedXcwCgYIKoZIzj0EAwIw\n\
ITEfMB0GA1UEAwwWbm90aW9uLWNsaSB0ZXN0IHJvb3QgQjAgFw0yNjExMjMwNzQ5\n\
MjBaGA8yMTI2MTAzMDA3NDkyMFowITEfMB0GA1UEAwwWbm90aW9uLWNsaSB0ZXN0\n\
IHJvb3QgQjBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABNkw5xb6RK7jU96F2WV8\n\
CgdyA/uoIpPd493r8AWLI6b+glLlvzY9KMyJwWTplcjQer46TOzUZwA9ilyn44Un\n\
vkyjUzBRMB0GA1UdDgQWBBS2Gj9XimD3VTGPa6S0vuQ2L+SRqzAfBgNVHSMEGDAW\n\
gBS2Gj9XimD3VTGPa6S0vuQ2L+SRqzAPBgNVHRMBAf8EBTADAQH/MAoGCCqGSM49\n\
BAMCA0cAMEQCIEaX+qVJDf1MKJd2ZGMhP9KhVkFxVJz19Bjiut4NDdiFAiBhJMIC\n\
ML51SCZp6W9ArN6b813CPGlfCIJiMUsrQFjm5Q==\n\
-----END CERTIFICATE-----\n";

    const BROKEN_DER_PEM: &str = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";

    fn fake_env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_string())
        }
    }

    fn write_pem(contents: &str) -> tempfile::NamedTempFile {
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(contents.as_bytes()).unwrap();
        f.flush().unwrap();
        f
    }

    #[test]
    fn loads_inline_pem_for_app_env_var_only() {
        let cfg = ExtraCaConfig::new("TEAMS_EXTRA_CA_PEM").with_user_agent("teams-cli/0.3.0");
        let (builder, reports) =
            client_builder_with(&cfg, fake_env(&[("TEAMS_EXTRA_CA_PEM", TEST_ROOT_A)])).unwrap();
        builder.build().unwrap();

        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].env_var, "TEAMS_EXTRA_CA_PEM");
        assert_eq!(reports[0].source, "inline PEM");
        assert!(reports[0].required);
        assert_eq!(reports[0].loaded_certs, 1);
        assert_eq!(reports[0].skipped_certs, 0);
        assert!(reports[0].warnings.is_empty());

        // Shared vars treat values strictly as file paths, never inline PEM.
        let loaded =
            load_extra_cas_with(&cfg, fake_env(&[("SSL_CERT_FILE", TEST_ROOT_A)])).unwrap();
        assert_eq!(loaded.cert_count(), 0);
        assert_eq!(loaded.reports.len(), 1);
        assert_eq!(loaded.reports[0].env_var, "SSL_CERT_FILE");
        assert!(!loaded.reports[0].required);
        assert!(!loaded.reports[0].warnings.is_empty());
    }

    #[test]
    fn loads_file_pem_bundle_and_deduplicates_paths() {
        let bundle = write_pem(&format!("{TEST_ROOT_A}\n{TEST_ROOT_B}"));
        let single = write_pem(TEST_ROOT_B);
        let bundle_path = bundle.path().to_string_lossy().into_owned();
        let single_path = single.path().to_string_lossy().into_owned();

        let cfg =
            ExtraCaConfig::with_app_env_vars(["SHAREPOINT_EXTRA_CA_PEM", "ONEDRIVE_EXTRA_CA_PEM"]);
        let loaded = load_extra_cas_with(
            &cfg,
            fake_env(&[
                ("SHAREPOINT_EXTRA_CA_PEM", &bundle_path),
                ("ONEDRIVE_EXTRA_CA_PEM", &bundle_path),
                ("SSL_CERT_FILE", &bundle_path),
                ("NODE_EXTRA_CA_CERTS", &single_path),
            ]),
        )
        .unwrap();

        assert_eq!(loaded.cert_count(), 3);
        assert_eq!(loaded.reports.len(), 2);
        assert_eq!(loaded.reports[0].env_var, "SHAREPOINT_EXTRA_CA_PEM");
        assert_eq!(loaded.reports[0].loaded_certs, 2);
        assert_eq!(loaded.reports[1].env_var, "NODE_EXTRA_CA_CERTS");
        assert_eq!(loaded.reports[1].loaded_certs, 1);
        assert!(loaded.warnings.is_empty());

        loaded
            .apply_to_builder(reqwest::Client::builder())
            .unwrap()
            .build()
            .unwrap();
    }

    #[test]
    fn skips_malformed_cert_in_mixed_bundle_and_reports_counts() {
        let mixed = write_pem(&format!("{BROKEN_DER_PEM}{TEST_ROOT_A}"));
        let mixed_path = mixed.path().to_string_lossy().into_owned();
        let cfg = ExtraCaConfig::new("OUTLOOK_EXTRA_CA_PEM");

        let loaded =
            load_extra_cas_with(&cfg, fake_env(&[("OUTLOOK_EXTRA_CA_PEM", &mixed_path)])).unwrap();
        assert_eq!(loaded.cert_count(), 1);
        assert_eq!(loaded.reports.len(), 1);
        assert_eq!(loaded.reports[0].loaded_certs, 1);
        assert_eq!(loaded.reports[0].skipped_certs, 1);
        assert_eq!(loaded.reports[0].warnings.len(), 1);
        assert!(!loaded.reports[0].warnings[0].contains("AAAA"));

        loaded
            .apply_to_builder(reqwest::Client::builder())
            .unwrap()
            .build()
            .unwrap();
    }

    #[test]
    fn invalid_required_source_errors_while_invalid_shared_source_warns() {
        let garbage = write_pem("this is not a PEM bundle\n");
        let only_broken = write_pem(BROKEN_DER_PEM);
        let good = write_pem(TEST_ROOT_A);
        let garbage_path = garbage.path().to_string_lossy().into_owned();
        let only_broken_path = only_broken.path().to_string_lossy().into_owned();
        let good_path = good.path().to_string_lossy().into_owned();

        let cfg = ExtraCaConfig::new("ONENOTE_EXTRA_CA_PEM");

        let err = load_extra_cas_with(&cfg, fake_env(&[("ONENOTE_EXTRA_CA_PEM", &garbage_path)]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("ONENOTE_EXTRA_CA_PEM"), "{err}");
        assert!(err.contains("no PEM certificates found"), "{err}");

        let err = load_extra_cas_with(
            &cfg,
            fake_env(&[("ONENOTE_EXTRA_CA_PEM", &only_broken_path)]),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("trust root"), "{err}");
        assert!(!err.contains("AAAA"), "{err}");

        let err = load_extra_cas_with(
            &cfg,
            fake_env(&[("ONENOTE_EXTRA_CA_PEM", "/nonexistent/corp-ca.pem")]),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("cannot read file"), "{err}");

        // Shared vars warn and do not abort the client build.
        let loaded = load_extra_cas_with(
            &cfg,
            fake_env(&[
                ("ONENOTE_EXTRA_CA_PEM", &good_path),
                ("SSL_CERT_FILE", &garbage_path),
                ("NODE_EXTRA_CA_CERTS", &only_broken_path),
            ]),
        )
        .unwrap();
        assert_eq!(loaded.cert_count(), 1);
        assert_eq!(loaded.reports.len(), 3);
        assert_eq!(loaded.warnings.len(), 2);
        assert!(loaded.warnings[0].contains("SSL_CERT_FILE"));
        assert!(loaded.warnings[1].contains("NODE_EXTRA_CA_CERTS"));
    }

    #[test]
    fn is_unknown_issuer_detects_rustls_io_wrapped_and_text_errors_only() {
        let rustls_err = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        assert!(is_unknown_issuer(&rustls_err));

        let io_wrapped = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        );
        assert!(is_unknown_issuer(&io_wrapped));

        let anyhow_wrapped = anyhow::Error::new(io_wrapped).context("Graph request failed");
        assert!(is_unknown_issuer_anyhow(&anyhow_wrapped));
        let annotated = annotate_tls_error(anyhow_wrapped, "TEAMS_EXTRA_CA_PEM");
        let rendered = format!("{annotated:#}");
        assert!(rendered.contains(TLS_UNTRUSTED_MARKER), "{rendered}");
        assert!(rendered.contains("TEAMS_EXTRA_CA_PEM"), "{rendered}");

        let text_err = anyhow!("SSL routines: self-signed certificate in certificate chain");
        assert!(is_unknown_issuer_anyhow(&text_err));

        // Non-unknown-issuer errors must return false.
        let expired = rustls::Error::InvalidCertificate(rustls::CertificateError::Expired);
        assert!(!is_unknown_issuer(&expired));

        let refused =
            std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "connection refused");
        assert!(!is_unknown_issuer(&refused));
        let passthrough = annotate_tls_error(anyhow::Error::new(refused), "TEAMS_EXTRA_CA_PEM");
        assert!(!format!("{passthrough:#}").contains(TLS_UNTRUSTED_MARKER));
    }

    #[test]
    fn cached_native_roots_layer_with_extra_ca_builder() {
        let cfg = ExtraCaConfig::new("BITEFOUNDRY_TEST_UNSET_EXTRA_CA_PEM")
            .with_shared_env_vars(Vec::<String>::new());
        let loaded = load_extra_cas_with(
            &cfg,
            fake_env(&[("BITEFOUNDRY_TEST_UNSET_EXTRA_CA_PEM", TEST_ROOT_A)]),
        )
        .unwrap();
        assert_eq!(loaded.cert_count(), 1);

        for _ in 0..2 {
            loaded
                .apply_to_builder(client_builder(&cfg).unwrap())
                .unwrap()
                .build()
                .unwrap();
        }
        assert!(std::ptr::eq(native_roots(), native_roots()));
    }

    #[cfg(feature = "tls-ws")]
    #[test]
    fn websocket_tls_config_builds_with_and_without_extra_cas() {
        let cfg = ExtraCaConfig::new("SHAREPOINT_EXTRA_CA_PEM");
        let _empty = websocket_tls_config_with(&cfg, fake_env(&[])).unwrap();
        let _with_inline =
            websocket_tls_config_with(&cfg, fake_env(&[("SHAREPOINT_EXTRA_CA_PEM", TEST_ROOT_A)]))
                .unwrap();
    }
}
