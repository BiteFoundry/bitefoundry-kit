//! Hardened token persistence: OS keyring with Linux D-Bus timeout & Windows credential-size
//! guards, atomic `0600` file fallback, and a thread-safe in-memory store for tests.

mod platform;

use std::{
    marker::PhantomData,
    path::PathBuf,
    sync::{Arc, RwLock},
};

use anyhow::{anyhow, Context, Result};
use serde::{de::DeserializeOwned, Serialize};

use crate::is_truthy_env;

pub use platform::{write_atomic_0600, WINDOWS_CRED_MAX_BYTES};

use platform::{
    delete_keyring_raw, load_json_file, platform_keyring_available, read_keyring_raw,
    remove_file_if_exists, should_bypass_keyring_for_size, write_keyring_raw,
};

/// Storage backend used to load or save a credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenBackend {
    /// Persisted in the native OS credential store.
    Keyring,
    /// Persisted in the `0600` atomic fallback file.
    FileFallback,
}

/// Generic persistence abstraction over serialized credentials/tokens.
pub trait TokenStore<T>: Send + Sync {
    /// Loads the stored value, returning `Ok(None)` when no credentials exist.
    fn load(&self) -> Result<Option<T>>;
    /// Like [`TokenStore::load`], returning the storage backend when known.
    fn load_with_backend(&self) -> Result<Option<(T, Option<TokenBackend>)>> {
        Ok(self.load()?.map(|val| (val, None)))
    }
    /// Persists `val`.
    fn save(&self, val: &T) -> Result<()>;
    /// Like [`TokenStore::save`], returning the storage backend when known.
    fn save_reporting_backend(&self, val: &T) -> Result<Option<TokenBackend>> {
        self.save(val).map(|()| None)
    }
    /// Deletes any stored value.
    fn clear(&self) -> Result<()>;
}

/// Thread-safe, clonable in-memory [`TokenStore`] for deterministic unit and integration tests.
#[derive(Debug)]
pub struct MemoryTokenStore<T> {
    value: Arc<RwLock<Option<T>>>,
}

impl<T> Clone for MemoryTokenStore<T> {
    fn clone(&self) -> Self {
        Self {
            value: Arc::clone(&self.value),
        }
    }
}

impl<T> Default for MemoryTokenStore<T> {
    fn default() -> Self {
        Self {
            value: Arc::new(RwLock::new(None)),
        }
    }
}

impl<T> MemoryTokenStore<T> {
    /// Creates an empty in-memory token store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an in-memory store pre-populated with `val`.
    pub fn with_value(val: T) -> Self {
        Self {
            value: Arc::new(RwLock::new(Some(val))),
        }
    }
}

impl<T: Clone + Send + Sync> TokenStore<T> for MemoryTokenStore<T> {
    fn load(&self) -> Result<Option<T>> {
        let guard = self
            .value
            .read()
            .map_err(|_| anyhow!("in-memory token store lock poisoned"))?;
        Ok(guard.clone())
    }

    fn save(&self, val: &T) -> Result<()> {
        let mut guard = self
            .value
            .write()
            .map_err(|_| anyhow!("in-memory token store lock poisoned"))?;
        *guard = Some(val.clone());
        Ok(())
    }

    fn clear(&self) -> Result<()> {
        let mut guard = self
            .value
            .write()
            .map_err(|_| anyhow!("in-memory token store lock poisoned"))?;
        *guard = None;
        Ok(())
    }
}

/// Configuration for [`KeyringTokenStore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyringStoreConfig {
    /// OS keyring service name (e.g. `"teams-cli"`, `"sharepoint-cli"`).
    pub service: String,
    /// OS keyring account/username (typically `"default"`).
    pub account: String,
    /// Path to the atomic `0600` JSON fallback file (e.g. `~/.config/<app>/credentials.json`).
    pub fallback_path: PathBuf,
    /// Optional environment variable name that disables the OS keyring when truthy
    /// (`1`, `true`, `yes`), e.g. `Some("TEAMS_DISABLE_KEYRING".into())`.
    pub disable_keyring_env: Option<String>,
}

impl KeyringStoreConfig {
    /// Creates a config with account `"default"` and no disable env var.
    pub fn new(service: impl Into<String>, fallback_path: impl Into<PathBuf>) -> Self {
        Self {
            service: service.into(),
            account: "default".to_string(),
            fallback_path: fallback_path.into(),
            disable_keyring_env: None,
        }
    }

    /// Sets the OS keyring account name.
    pub fn with_account(mut self, account: impl Into<String>) -> Self {
        self.account = account.into();
        self
    }

    /// Sets the `*_DISABLE_KEYRING` environment variable name.
    pub fn with_disable_keyring_env(mut self, env_var: impl Into<String>) -> Self {
        self.disable_keyring_env = Some(env_var.into());
        self
    }
}

/// OS keyring token store with hardened Linux/Windows guards and atomic `0600` file fallback.
#[derive(Debug, Clone)]
pub struct KeyringTokenStore<T> {
    config: KeyringStoreConfig,
    _marker: PhantomData<fn() -> T>,
}

impl<T: Serialize + DeserializeOwned> KeyringTokenStore<T> {
    /// Constructs a new [`KeyringTokenStore`] from `config`.
    pub fn new(config: KeyringStoreConfig) -> Self {
        Self {
            config,
            _marker: PhantomData,
        }
    }

    /// Returns the store configuration.
    pub fn config(&self) -> &KeyringStoreConfig {
        &self.config
    }

    /// Returns whether the OS keyring should be attempted for this store.
    pub fn should_use_keyring(&self) -> bool {
        if self.keyring_disabled_by_env() {
            return false;
        }
        platform_keyring_available()
    }

    fn keyring_disabled_by_env(&self) -> bool {
        self.config
            .disable_keyring_env
            .as_deref()
            .is_some_and(|env_var| is_truthy_env(std::env::var(env_var).ok().as_deref()))
    }

    /// Attempts to read and deserialize the value from the OS keyring only.
    pub fn load_keyring(&self) -> Option<T> {
        if !self.should_use_keyring() {
            return None;
        }
        let secret_json = read_keyring_raw(&self.config.service, &self.config.account)?;
        if secret_json.trim().is_empty() {
            return None;
        }
        serde_json::from_str::<T>(&secret_json).ok()
    }

    /// Reads and deserializes the value from the `0600` fallback file only.
    pub fn load_fallback(&self) -> Result<Option<T>> {
        load_json_file(&self.config.fallback_path)
    }

    /// Loads from both keyring and fallback file, choosing the fallback value when
    /// `prefer_fallback(&keyring_val, &fallback_val)` returns `true`.
    pub fn load_preferring<F>(&self, prefer_fallback: F) -> Result<Option<T>>
    where
        F: FnOnce(&T, &T) -> bool,
    {
        let kr = self.load_keyring();
        let fl = self.load_fallback()?;
        match (kr, fl) {
            (Some(k), Some(f)) => {
                if prefer_fallback(&k, &f) {
                    Ok(Some(f))
                } else {
                    Ok(Some(k))
                }
            }
            (Some(k), None) => Ok(Some(k)),
            (None, Some(f)) => Ok(Some(f)),
            (None, None) => Ok(None),
        }
    }

    /// Saves `val` to the OS keyring when available and within platform limits, otherwise falling
    /// back to the atomic `0600` file. Returns which backend stored the credential.
    pub fn save_with_backend(&self, val: &T) -> Result<TokenBackend> {
        let json =
            serde_json::to_string_pretty(val).context("Failed to serialize credential payload")?;

        if !self.should_use_keyring()
            || should_bypass_keyring_for_size(cfg!(target_os = "windows"), json.len())
        {
            write_atomic_0600(&self.config.fallback_path, json.as_bytes())?;
            return Ok(TokenBackend::FileFallback);
        }

        if write_keyring_raw(&self.config.service, &self.config.account, &json) {
            let _ = remove_file_if_exists(&self.config.fallback_path);
            return Ok(TokenBackend::Keyring);
        }

        delete_keyring_raw(&self.config.service, &self.config.account);
        write_atomic_0600(&self.config.fallback_path, json.as_bytes())?;
        Ok(TokenBackend::FileFallback)
    }

    /// Saves `val` to the OS keyring (when allowed and within size limits) AND mirrors it to the
    /// `0600` fallback file so processes without keyring access can still read the latest token.
    pub fn save_mirrored(&self, val: &T) -> Result<TokenBackend> {
        let json =
            serde_json::to_string_pretty(val).context("Failed to serialize credential payload")?;

        if !self.should_use_keyring()
            || should_bypass_keyring_for_size(cfg!(target_os = "windows"), json.len())
        {
            write_atomic_0600(&self.config.fallback_path, json.as_bytes())?;
            return Ok(TokenBackend::FileFallback);
        }

        if write_keyring_raw(&self.config.service, &self.config.account, &json) {
            let _ = write_atomic_0600(&self.config.fallback_path, json.as_bytes());
            return Ok(TokenBackend::Keyring);
        }

        delete_keyring_raw(&self.config.service, &self.config.account);
        write_atomic_0600(&self.config.fallback_path, json.as_bytes())?;
        Ok(TokenBackend::FileFallback)
    }
}

impl<T: Serialize + DeserializeOwned + Send + Sync> TokenStore<T> for KeyringTokenStore<T> {
    fn load(&self) -> Result<Option<T>> {
        Ok(self.load_with_backend()?.map(|(val, _)| val))
    }

    fn load_with_backend(&self) -> Result<Option<(T, Option<TokenBackend>)>> {
        if let Some(val) = self.load_keyring() {
            return Ok(Some((val, Some(TokenBackend::Keyring))));
        }
        Ok(self
            .load_fallback()?
            .map(|val| (val, Some(TokenBackend::FileFallback))))
    }

    fn save(&self, val: &T) -> Result<()> {
        let _ = self.save_with_backend(val)?;
        Ok(())
    }

    fn save_reporting_backend(&self, val: &T) -> Result<Option<TokenBackend>> {
        self.save_with_backend(val).map(Some)
    }

    fn clear(&self) -> Result<()> {
        if self.should_use_keyring() {
            delete_keyring_raw(&self.config.service, &self.config.account);
        }
        remove_file_if_exists(&self.config.fallback_path)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde::Deserialize;

    use super::*;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    struct SampleToken {
        token: String,
        expires_at: i64,
    }

    #[test]
    fn memory_token_store_roundtrip() {
        let store = MemoryTokenStore::<SampleToken>::new();
        assert_eq!(store.load().unwrap(), None);
        assert_eq!(store.load_with_backend().unwrap(), None);

        let tok = SampleToken {
            token: "abc".into(),
            expires_at: 1000,
        };
        store.save(&tok).unwrap();
        assert_eq!(store.save_reporting_backend(&tok).unwrap(), None);
        assert_eq!(
            store.load_with_backend().unwrap(),
            Some((tok.clone(), None))
        );
        let cloned = store.clone();
        assert_eq!(cloned.load().unwrap(), Some(tok));

        cloned.clear().unwrap();
        assert_eq!(store.load().unwrap(), None);
    }

    #[test]
    fn keyring_store_respects_disable_keyring_env_and_writes_0600_fallback() {
        let _guard = ENV_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("credentials.json");
        let env_name = "BITEFOUNDRY_AUTH_TEST_DISABLE_KEYRING_1";
        std::env::set_var(env_name, "1");

        let cfg = KeyringStoreConfig::new("bitefoundry-auth-test-disabled", &path)
            .with_disable_keyring_env(env_name);
        let store = KeyringTokenStore::<SampleToken>::new(cfg);

        assert!(!store.should_use_keyring());
        let tok = SampleToken {
            token: "fallback-secret".into(),
            expires_at: 2000,
        };
        assert_eq!(
            store.save_with_backend(&tok).unwrap(),
            TokenBackend::FileFallback
        );
        assert_eq!(
            store.save_reporting_backend(&tok).unwrap(),
            Some(TokenBackend::FileFallback)
        );
        assert!(path.exists());
        assert_eq!(
            store.load_with_backend().unwrap(),
            Some((tok.clone(), Some(TokenBackend::FileFallback)))
        );
        assert_eq!(store.load().unwrap(), Some(tok));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let tok2 = SampleToken {
            token: "updated-secret".into(),
            expires_at: 3000,
        };
        store.save(&tok2).unwrap();
        assert_eq!(store.load().unwrap(), Some(tok2));

        store.clear().unwrap();
        assert!(!path.exists());
        assert_eq!(store.load().unwrap(), None);

        std::env::remove_var(env_name);
    }

    #[test]
    fn oversize_payload_exceeds_windows_cred_limit_and_falls_back_to_file() {
        assert!(!should_bypass_keyring_for_size(
            true,
            WINDOWS_CRED_MAX_BYTES
        ));
        assert!(should_bypass_keyring_for_size(
            true,
            WINDOWS_CRED_MAX_BYTES + 1
        ));
        assert!(!should_bypass_keyring_for_size(
            false,
            WINDOWS_CRED_MAX_BYTES + 1000
        ));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oversize.json");
        let service = format!("bitefoundry-auth-test-oversize-{}", std::process::id());
        #[cfg(not(target_os = "windows"))]
        let (_guard, cfg) = {
            let g = ENV_LOCK.lock().unwrap();
            std::env::set_var("BITEFOUNDRY_AUTH_TEST_OVERSIZE_DISABLE", "true");
            (
                g,
                KeyringStoreConfig::new(service, &path)
                    .with_disable_keyring_env("BITEFOUNDRY_AUTH_TEST_OVERSIZE_DISABLE"),
            )
        };
        #[cfg(target_os = "windows")]
        let cfg = KeyringStoreConfig::new(service, &path);

        let store = KeyringTokenStore::<SampleToken>::new(cfg);
        let big = SampleToken {
            token: "x".repeat(WINDOWS_CRED_MAX_BYTES + 500),
            expires_at: 9999,
        };
        let backend = store.save_with_backend(&big).unwrap();
        assert_eq!(backend, TokenBackend::FileFallback);
        assert!(path.exists());
        assert_eq!(store.load_fallback().unwrap(), Some(big));

        store.clear().unwrap();
        #[cfg(not(target_os = "windows"))]
        std::env::remove_var("BITEFOUNDRY_AUTH_TEST_OVERSIZE_DISABLE");
    }
}
