//! Shared Microsoft 365 session discovery (e.g. allowing `sharepoint`, `outlook`, or `onenote`
//! to reuse an existing `teams-cli` M365 keyring or fallback session).

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::Deserialize;

use crate::store::{KeyringStoreConfig, KeyringTokenStore};

use super::M365Tokens;

/// Discovers stored [`M365Tokens`] from another BiteFoundry M365 app's keyring service and/or
/// `0600` fallback file (e.g. `source_service = "teams-cli"`, `source_fallback = <teams>/credentials.json`).
///
/// Honors all hardened Linux D-Bus timeout guards and prefers whichever source has the newer
/// `expires_at_unix` timestamp when both exist.
pub fn discover_shared_m365_tokens(
    source_service: &str,
    source_fallback: &Path,
) -> Result<Option<M365Tokens>> {
    let disable_env = derive_disable_keyring_env(source_service);
    let mut cfg = KeyringStoreConfig::new(source_service, source_fallback);
    if let Some(env_var) = disable_env {
        cfg = cfg.with_disable_keyring_env(env_var);
    }
    let store = KeyringTokenStore::<M365Tokens>::new(cfg);
    store.load_preferring(|kr, fl| fl.expires_at_unix > kr.expires_at_unix)
}

/// Discovers an external `token_file` configured for a shared M365 source app by checking
/// `env_var` first (e.g. `Some("TEAMS_TOKEN_FILE")`) and then reading `token_file` from
/// `source_config_dir/config.toml`.
pub fn discover_shared_m365_token_file(
    source_config_dir: &Path,
    env_var: Option<&str>,
) -> Option<PathBuf> {
    if let Some(key) = env_var {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(expand_leading_tilde(trimmed));
            }
        }
    }

    let cfg_path = source_config_dir.join("config.toml");
    let raw = std::fs::read_to_string(&cfg_path).ok()?;

    #[derive(Deserialize)]
    struct SharedAppConfig {
        #[serde(default)]
        token_file: String,
    }

    let parsed: SharedAppConfig = toml::from_str(&raw).ok()?;
    let trimmed = parsed.token_file.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(expand_leading_tilde(trimmed))
    }
}

fn derive_disable_keyring_env(source_service: &str) -> Option<String> {
    let base = source_service
        .trim()
        .strip_suffix("-cli")
        .unwrap_or(source_service.trim());
    let sanitized: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        None
    } else {
        Some(format!("{sanitized}_DISABLE_KEYRING"))
    }
}

fn expand_leading_tilde(input: &str) -> PathBuf {
    if let Some(rest) = input
        .strip_prefix("~/")
        .or_else(|| input.strip_prefix("~\\"))
    {
        if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(input)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn discovers_shared_m365_fallback_tokens_with_legacy_schema() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("SHAREDTEST_DISABLE_KEYRING", "1");

        let dir = tempfile::tempdir().unwrap();
        let creds = dir.path().join("credentials.json");
        std::fs::write(
            &creds,
            r#"{
                "access_token": "shared-tok",
                "refresh_token": "shared-rt",
                "expires_at": 2100000000,
                "tenant_id": "t-shared",
                "client_id": "c-shared",
                "user_email": "shared@contoso.com"
            }"#,
        )
        .unwrap();

        let found = discover_shared_m365_tokens("sharedtest-cli", &creds)
            .unwrap()
            .unwrap();
        assert_eq!(found.access_token, "shared-tok");
        assert_eq!(found.refresh_token.as_deref(), Some("shared-rt"));
        assert_eq!(found.expires_at_unix, 2_100_000_000);
        assert_eq!(found.account_hint.as_deref(), Some("shared@contoso.com"));

        std::env::remove_var("SHAREDTEST_DISABLE_KEYRING");
    }

    #[test]
    fn discovers_shared_m365_token_file_from_config_toml_and_env() {
        let _guard = ENV_LOCK.lock().unwrap();
        let env_var = "BFAUTH_TEST_SHARED_TOKEN_FILE";
        std::env::remove_var(env_var);

        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            discover_shared_m365_token_file(dir.path(), Some(env_var)),
            None
        );

        std::fs::write(
            dir.path().join("config.toml"),
            "token_file = \"/var/run/m365/token.json\"\n",
        )
        .unwrap();
        assert_eq!(
            discover_shared_m365_token_file(dir.path(), Some(env_var)),
            Some(PathBuf::from("/var/run/m365/token.json"))
        );

        std::env::set_var(env_var, "/tmp/override.token");
        assert_eq!(
            discover_shared_m365_token_file(dir.path(), Some(env_var)),
            Some(PathBuf::from("/tmp/override.token"))
        );
        std::env::remove_var(env_var);
    }
}
