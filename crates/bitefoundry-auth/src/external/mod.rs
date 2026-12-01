//! External token brokers: `*_ACCESS_TOKEN`, `*_TOKEN_FILE` with `(mtime, len)` caching,
//! and `*_TOKEN_REFRESH_CMD` execution with timeout, failure cooldown, and double-checked mutex.

mod parse;

#[cfg(test)]
mod tests;

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{anyhow, bail, Context, Result};

pub use parse::parse_external_token_payload;

use parse::{execute_refresh_shell, now_unix_secs};

const DEFAULT_REFRESH_TIMEOUT: Duration = Duration::from_secs(60);
const DEFAULT_FAILURE_COOLDOWN: Duration = Duration::from_secs(15);

/// Environment variable names and timing knobs for [`ExternalTokenBroker`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalTokenConfig {
    /// Environment variable carrying a raw access token (e.g. `"TEAMS_ACCESS_TOKEN"`).
    pub token_env: String,
    /// Environment variable pointing to an external token file (e.g. `"TEAMS_TOKEN_FILE"`).
    pub token_file_env: String,
    /// Environment variable holding a shell refresh command (e.g. `"TEAMS_TOKEN_REFRESH_CMD"`).
    pub refresh_cmd_env: String,
    /// Maximum runtime for the external refresh shell command (default: 60s).
    pub refresh_timeout: Duration,
    /// Cooldown after a failed refresh command while the existing token is still valid (default: 15s).
    pub failure_cooldown: Duration,
}

impl ExternalTokenConfig {
    /// Builds a standard `{PREFIX}_ACCESS_TOKEN` / `{PREFIX}_TOKEN_FILE` / `{PREFIX}_TOKEN_REFRESH_CMD`
    /// configuration with default 60s refresh timeout and 15s failure cooldown.
    pub fn from_prefix(prefix: &str) -> Self {
        let p = prefix.trim().to_ascii_uppercase();
        Self {
            token_env: format!("{p}_ACCESS_TOKEN"),
            token_file_env: format!("{p}_TOKEN_FILE"),
            refresh_cmd_env: format!("{p}_TOKEN_REFRESH_CMD"),
            refresh_timeout: DEFAULT_REFRESH_TIMEOUT,
            failure_cooldown: DEFAULT_FAILURE_COOLDOWN,
        }
    }

    /// Overrides the refresh command timeout.
    pub fn with_refresh_timeout(mut self, timeout: Duration) -> Self {
        self.refresh_timeout = timeout;
        self
    }

    /// Overrides the refresh failure cooldown duration.
    pub fn with_failure_cooldown(mut self, cooldown: Duration) -> Self {
        self.failure_cooldown = cooldown;
        self
    }
}

/// Origin of a [`ResolvedExternalToken`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalTokenSource {
    /// Loaded from `*_ACCESS_TOKEN`.
    Env,
    /// Loaded from `*_TOKEN_FILE` or a configured file path.
    TokenFile(PathBuf),
    /// Obtained from `*_TOKEN_REFRESH_CMD` stdout.
    RefreshCmd,
}

/// Access token resolved from an external env var, file, or refresh command.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedExternalToken {
    /// Normalized bearer access token (without leading `"Bearer "`).
    pub access_token: String,
    /// Optional refresh token parsed from a JSON payload.
    pub refresh_token: Option<String>,
    /// Expiration timestamp in Unix epoch seconds (from JSON field or JWT `exp` claim).
    pub expires_at_unix: Option<i64>,
    /// Optional client ID parsed from JSON or JWT `appid`/`azp`.
    pub client_id: Option<String>,
    /// Optional tenant ID parsed from JSON or JWT `tid`.
    pub tenant_id: Option<String>,
    /// Where this token was loaded from.
    pub source: ExternalTokenSource,
}

impl fmt::Debug for ResolvedExternalToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedExternalToken")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("expires_at_unix", &self.expires_at_unix)
            .field("client_id", &self.client_id)
            .field("tenant_id", &self.tenant_id)
            .field("source", &self.source)
            .finish()
    }
}

impl ResolvedExternalToken {
    /// Returns `true` if `expires_at_unix` is known and at or before `now + leeway`.
    pub fn is_expired_within(&self, leeway: Duration) -> bool {
        let Some(exp) = self.expires_at_unix else {
            return false;
        };
        exp <= now_unix_secs().saturating_add(leeway.as_secs() as i64)
    }
}

#[derive(Clone, Default)]
struct BrokerCache {
    env_token: Option<(String, ResolvedExternalToken)>,
    file_token: Option<(PathBuf, Option<SystemTime>, u64, ResolvedExternalToken)>,
}

/// Thread-safe external token broker with `(mtime, len)` file caching, double-checked refresh
/// locking, timeout enforcement, and failure cooldown.
#[derive(Clone)]
pub struct ExternalTokenBroker {
    config: ExternalTokenConfig,
    token_file_override: Option<PathBuf>,
    refresh_cmd_override: Option<String>,
    cache: Arc<std::sync::Mutex<BrokerCache>>,
    refresh_mutex: Arc<tokio::sync::Mutex<()>>,
    cooldown_until: Arc<std::sync::Mutex<Option<Instant>>>,
    last_refreshed: Arc<tokio::sync::RwLock<Option<ResolvedExternalToken>>>,
}

impl ExternalTokenBroker {
    /// Creates a new broker with the given [`ExternalTokenConfig`].
    pub fn new(config: ExternalTokenConfig) -> Self {
        Self {
            config,
            token_file_override: None,
            refresh_cmd_override: None,
            cache: Arc::new(std::sync::Mutex::new(BrokerCache::default())),
            refresh_mutex: Arc::new(tokio::sync::Mutex::new(())),
            cooldown_until: Arc::new(std::sync::Mutex::new(None)),
            last_refreshed: Arc::new(tokio::sync::RwLock::new(None)),
        }
    }

    /// Sets a fallback token file path (e.g. from `config.toml`) used when `token_file_env` is unset.
    pub fn with_token_file_override(mut self, path: Option<PathBuf>) -> Self {
        self.token_file_override = path;
        self
    }

    /// Sets a fallback refresh command (e.g. from `config.toml`) used when `refresh_cmd_env` is unset.
    pub fn with_refresh_cmd_override(mut self, cmd: Option<String>) -> Self {
        self.refresh_cmd_override = cmd.filter(|s| !s.trim().is_empty());
        self
    }

    /// Returns the broker's configuration.
    pub fn config(&self) -> &ExternalTokenConfig {
        &self.config
    }

    /// Resolves the active external token file path (env var takes precedence over override).
    pub fn resolved_token_file(&self) -> Option<PathBuf> {
        if let Ok(val) = std::env::var(&self.config.token_file_env) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
        self.token_file_override.clone()
    }

    /// Resolves the active refresh shell command (env var takes precedence over override).
    pub fn resolved_refresh_cmd(&self) -> Option<String> {
        if let Ok(val) = std::env::var(&self.config.refresh_cmd_env) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        self.refresh_cmd_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// Returns `true` if a refresh command is configured via env var or override.
    pub fn has_refresh_cmd(&self) -> bool {
        self.resolved_refresh_cmd().is_some()
    }

    /// Returns `true` if any external token source (`*_ACCESS_TOKEN`, `*_TOKEN_FILE`, or
    /// `*_TOKEN_REFRESH_CMD`) is configured.
    pub fn has_external_source(&self) -> bool {
        self.load_env_token().is_some()
            || self.resolved_token_file().is_some()
            || self.has_refresh_cmd()
    }

    /// Clears the in-memory env and file caches.
    pub fn invalidate_cache(&self) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.env_token = None;
            guard.file_token = None;
        }
    }

    /// Loads and caches the token from `config.token_env`, returning `None` when unset or empty.
    pub fn load_env_token(&self) -> Option<ResolvedExternalToken> {
        let Ok(raw) = std::env::var(&self.config.token_env) else {
            if let Ok(mut guard) = self.cache.lock() {
                guard.env_token = None;
            }
            return None;
        };

        if let Ok(guard) = self.cache.lock() {
            if let Some((ref cached_raw, ref cached_tok)) = guard.env_token {
                if *cached_raw == raw {
                    return Some(cached_tok.clone());
                }
            }
        }

        let parsed = parse_external_token_payload(&raw, ExternalTokenSource::Env).ok();
        if let Ok(mut guard) = self.cache.lock() {
            guard.env_token = parsed.as_ref().map(|tok| (raw, tok.clone()));
        }
        parsed
    }

    /// Loads a token from `path`, caching the parsed result keyed by `(path, mtime, len)`.
    pub fn load_token_file(&self, path: &Path) -> Result<ResolvedExternalToken> {
        let meta = std::fs::metadata(path)
            .with_context(|| format!("Failed to read external token file: {}", path.display()))?;
        let modified = meta.modified().ok();
        let len = meta.len();

        if modified.is_some() {
            if let Ok(guard) = self.cache.lock() {
                if let Some((ref cached_path, cached_mod, cached_len, ref tok)) = guard.file_token {
                    if cached_path == path && cached_mod == modified && cached_len == len {
                        return Ok(tok.clone());
                    }
                }
            }
        }

        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read external token file: {}", path.display()))?;
        match parse_external_token_payload(&raw, ExternalTokenSource::TokenFile(path.to_path_buf()))
        {
            Ok(tok) => {
                if let Ok(mut guard) = self.cache.lock() {
                    guard.file_token = Some((path.to_path_buf(), modified, len, tok.clone()));
                }
                Ok(tok)
            }
            Err(err) => {
                if let Ok(mut guard) = self.cache.lock() {
                    guard.file_token = None;
                }
                Err(err)
            }
        }
    }

    /// Resolves the highest-precedence configured static external token:
    /// `*_ACCESS_TOKEN` env var first, then `*_TOKEN_FILE`.
    pub fn load_configured(&self) -> Result<Option<ResolvedExternalToken>> {
        if let Some(env_tok) = self.load_env_token() {
            return Ok(Some(env_tok));
        }
        if let Some(path) = self.resolved_token_file() {
            return self.load_token_file(&path).map(Some);
        }
        Ok(None)
    }

    /// Executes `*_TOKEN_REFRESH_CMD` under a double-checked mutex with timeout and failure cooldown.
    pub async fn refresh_via_command(
        &self,
        current: Option<&ResolvedExternalToken>,
        allow_cooldown: bool,
    ) -> Result<ResolvedExternalToken> {
        let _lock = self.refresh_mutex.lock().await;
        let old_token = current.map(|c| c.access_token.as_str());
        let token_file = self.resolved_token_file();

        if let Some(ref path) = token_file {
            if let Ok(reloaded) = self.load_token_file(path) {
                if !reloaded.is_expired_within(Duration::from_secs(60))
                    && Some(reloaded.access_token.as_str()) != old_token
                {
                    return Ok(reloaded);
                }
            }
        } else if let Some(mem) = self.last_refreshed.read().await.clone() {
            if !mem.is_expired_within(Duration::from_secs(60))
                && Some(mem.access_token.as_str()) != old_token
            {
                return Ok(mem);
            }
        }

        if allow_cooldown {
            if let Some(cur) = current {
                if !cur.is_expired_within(Duration::ZERO) {
                    if let Ok(guard) = self.cooldown_until.lock() {
                        if guard.is_some_and(|until| Instant::now() < until) {
                            return Ok(cur.clone());
                        }
                    }
                }
            }
        }

        let cmd_str = self.resolved_refresh_cmd().ok_or_else(|| {
            anyhow!(
                "No external refresh command configured ({})",
                self.config.refresh_cmd_env
            )
        })?;

        let exec_res = execute_refresh_shell(
            &cmd_str,
            &self.config.token_file_env,
            token_file.as_deref(),
            self.config.refresh_timeout,
        )
        .await;

        match exec_res {
            Ok(stdout) => {
                self.invalidate_cache();
                let parsed = self
                    .resolve_post_refresh_token(token_file.as_deref(), old_token, &stdout)
                    .await;
                let new_tok = match parsed {
                    Ok(t) => t,
                    Err(err) => return self.handle_refresh_failure(current, &err.to_string()),
                };
                if new_tok.is_expired_within(Duration::ZERO) {
                    bail!("External token refresh succeeded but returned an already-expired token");
                }
                self.clear_cooldown();
                Ok(new_tok)
            }
            Err(err) => self.handle_refresh_failure(current, &err.to_string()),
        }
    }

    async fn resolve_post_refresh_token(
        &self,
        token_file: Option<&Path>,
        old_token: Option<&str>,
        stdout: &str,
    ) -> Result<ResolvedExternalToken> {
        if let Some(path) = token_file {
            if path.exists() {
                match self.load_token_file(path) {
                    Ok(file_tok)
                        if Some(file_tok.access_token.as_str()) != old_token
                            || stdout.trim().is_empty() =>
                    {
                        return Ok(file_tok);
                    }
                    Ok(file_tok) => {
                        if let Ok(stdout_tok) =
                            parse_external_token_payload(stdout, ExternalTokenSource::RefreshCmd)
                        {
                            *self.last_refreshed.write().await = Some(stdout_tok.clone());
                            return Ok(stdout_tok);
                        }
                        return Ok(file_tok);
                    }
                    Err(file_err) => {
                        return parse_external_token_payload(
                            stdout,
                            ExternalTokenSource::RefreshCmd,
                        )
                        .map_err(|_| file_err);
                    }
                }
            }
        }
        let tok = parse_external_token_payload(stdout, ExternalTokenSource::RefreshCmd)?;
        *self.last_refreshed.write().await = Some(tok.clone());
        Ok(tok)
    }

    fn handle_refresh_failure(
        &self,
        current: Option<&ResolvedExternalToken>,
        err: &str,
    ) -> Result<ResolvedExternalToken> {
        if let Some(cur) = current {
            if !cur.is_expired_within(Duration::ZERO) {
                self.record_cooldown();
                return Ok(cur.clone());
            }
        }
        bail!("External token refresh failed: {err}")
    }

    fn record_cooldown(&self) {
        if let Ok(mut guard) = self.cooldown_until.lock() {
            *guard = Some(Instant::now() + self.config.failure_cooldown);
        }
    }

    fn clear_cooldown(&self) {
        if let Ok(mut guard) = self.cooldown_until.lock() {
            *guard = None;
        }
    }
}
