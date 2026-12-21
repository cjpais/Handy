//! Secret storage for the local editor.
//!
//! On macOS secrets live in the login Keychain behind `/usr/bin/security`.
//! Nothing in this module writes a plaintext secret to disk; legacy JSON
//! sources (`local.json`, `settings_store.json`) are only read during an
//! explicit migration and are scrubbed once the Keychain copy succeeds.

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const OPENCODE_API_KEY: &str = "opencode_api_key";
pub const EDITOR_BEARER_TOKEN: &str = "editor_bearer_token";
pub const DEFAULT_SERVICE: &str = "com.pais.handy.editor";

#[derive(Debug)]
pub enum SecretError {
    Backend(String),
    Io(String),
    Json(String),
}

impl std::fmt::Display for SecretError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Backend(message) => write!(f, "secret backend error: {message}"),
            Self::Io(message) => write!(f, "secret file error: {message}"),
            Self::Json(message) => write!(f, "secret json error: {message}"),
        }
    }
}

impl std::error::Error for SecretError {}

pub type SecretResult<T> = Result<T, SecretError>;

/// Abstract Keychain backend so unit tests can exercise caching and migration
/// without touching the login Keychain.
pub trait KeychainBackend: Send + Sync {
    fn get(&self, service: &str, account: &str) -> SecretResult<Option<String>>;
    fn set(&self, service: &str, account: &str, secret: &str) -> SecretResult<()>;
    fn delete(&self, service: &str, account: &str) -> SecretResult<()>;
}

/// macOS Keychain access through `/usr/bin/security`.
#[derive(Debug, Default, Clone)]
pub struct SecurityCliBackend;

impl SecurityCliBackend {
    fn security_path() -> &'static str {
        "/usr/bin/security"
    }
}

impl KeychainBackend for SecurityCliBackend {
    fn get(&self, service: &str, account: &str) -> SecretResult<Option<String>> {
        #[cfg(target_os = "macos")]
        {
            let output = Command::new(Self::security_path())
                .args(["find-generic-password", "-a", account, "-s", service, "-w"])
                .output()
                .map_err(|error| SecretError::Backend(error.to_string()))?;
            if !output.status.success() {
                // `security` exits non-zero when the item does not exist.
                return Ok(None);
            }
            let value = String::from_utf8_lossy(&output.stdout)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            Ok((!value.is_empty()).then_some(value))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (service, account);
            Ok(None)
        }
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> SecretResult<()> {
        #[cfg(target_os = "macos")]
        {
            if secret.is_empty() {
                return Err(SecretError::Backend(
                    "refusing to store an empty secret".into(),
                ));
            }
            let status = Command::new(Self::security_path())
                .args([
                    "add-generic-password",
                    "-U",
                    "-a",
                    account,
                    "-s",
                    service,
                    "-w",
                    secret,
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map_err(|error| SecretError::Backend(error.to_string()))?;
            if status.success() {
                Ok(())
            } else {
                Err(SecretError::Backend(format!(
                    "security add-generic-password exited with {status}"
                )))
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (service, account, secret);
            Err(SecretError::Backend(
                "macOS Keychain is unavailable on this platform".into(),
            ))
        }
    }

    fn delete(&self, service: &str, account: &str) -> SecretResult<()> {
        #[cfg(target_os = "macos")]
        {
            let status = Command::new(Self::security_path())
                .args(["delete-generic-password", "-a", account, "-s", service])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map_err(|error| SecretError::Backend(error.to_string()))?;
            // Missing items are not an error for delete.
            let _ = status;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (service, account);
            Ok(())
        }
    }
}

/// Purely in-memory backend for tests and non-macOS fallbacks.
#[derive(Debug, Default)]
pub struct MemoryKeychainBackend {
    values: Mutex<HashMap<(String, String), String>>,
}

impl MemoryKeychainBackend {
    pub fn new() -> Self {
        Self::default()
    }
}

impl KeychainBackend for MemoryKeychainBackend {
    fn get(&self, service: &str, account: &str) -> SecretResult<Option<String>> {
        Ok(self
            .values
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&(service.to_string(), account.to_string()))
            .cloned())
    }

    fn set(&self, service: &str, account: &str, secret: &str) -> SecretResult<()> {
        if secret.is_empty() {
            return Err(SecretError::Backend(
                "refusing to store an empty secret".into(),
            ));
        }
        self.values
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                (service.to_string(), account.to_string()),
                secret.to_string(),
            );
        Ok(())
    }

    fn delete(&self, service: &str, account: &str) -> SecretResult<()> {
        self.values
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&(service.to_string(), account.to_string()));
        Ok(())
    }
}

/// Keychain access with an in-memory cache.
#[derive(Clone)]
pub struct SecretStore {
    service: String,
    backend: Arc<dyn KeychainBackend>,
    cache: Arc<Mutex<HashMap<String, String>>>,
}

impl std::fmt::Debug for SecretStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretStore")
            .field("service", &self.service)
            .finish_non_exhaustive()
    }
}

impl Default for SecretStore {
    fn default() -> Self {
        Self::system_default()
    }
}

impl SecretStore {
    pub fn system_default() -> Self {
        Self::with_backend(DEFAULT_SERVICE, Arc::new(SecurityCliBackend))
    }

    pub fn with_backend(service: impl Into<String>, backend: Arc<dyn KeychainBackend>) -> Self {
        Self {
            service: service.into(),
            backend,
            cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn memory() -> Self {
        Self::with_backend(DEFAULT_SERVICE, Arc::new(MemoryKeychainBackend::new()))
    }

    fn cached(&self, account: &str) -> Option<String> {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(account)
            .cloned()
    }

    fn remember(&self, account: &str, secret: &str) {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(account.to_string(), secret.to_string());
    }

    fn forget(&self, account: &str) {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(account);
    }

    /// Read a secret from cache or the Keychain. Empty values read as missing.
    pub fn load(&self, account: &str) -> SecretResult<Option<String>> {
        if let Some(secret) = self.cached(account) {
            return Ok(Some(secret));
        }
        let secret = self
            .backend
            .get(&self.service, account)?
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        if let Some(value) = secret.as_deref() {
            self.remember(account, value);
        }
        Ok(secret)
    }

    /// Store a secret in the Keychain and cache. Empty secrets are rejected.
    pub fn store(&self, account: &str, secret: &str) -> SecretResult<()> {
        let secret = secret.trim();
        if secret.is_empty() {
            return Err(SecretError::Backend(
                "refusing to store an empty secret".into(),
            ));
        }
        self.backend.set(&self.service, account, secret)?;
        self.remember(account, secret);
        Ok(())
    }

    pub fn delete(&self, account: &str) -> SecretResult<()> {
        self.backend.delete(&self.service, account)?;
        self.forget(account);
        Ok(())
    }

    /// Look up the Keychain first, then an environment variable, then a legacy
    /// value already loaded into memory. Never writes the fallback to disk.
    pub fn resolve(&self, account: &str, env_var: &str, legacy: Option<&str>) -> Option<String> {
        if let Ok(Some(secret)) = self.load(account) {
            return Some(secret);
        }
        if let Ok(value) = std::env::var(env_var) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
        legacy
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationReport {
    pub migrated: Vec<String>,
    pub scrubbed_files: Vec<String>,
    pub errors: Vec<String>,
}

fn set_unix_mode_600(path: &Path) -> SecretResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|error| SecretError::Io(error.to_string()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn write_private_json(path: &Path, value: &Value) -> SecretResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| SecretError::Io("file has no parent directory".into()))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| SecretError::Io(error.to_string()))?;
    serde_json::to_writer_pretty(&mut file, value)
        .map_err(|error| SecretError::Json(error.to_string()))?;
    use std::io::Write;
    writeln!(file).map_err(|error| SecretError::Io(error.to_string()))?;
    file.as_file()
        .sync_all()
        .map_err(|error| SecretError::Io(error.to_string()))?;
    set_unix_mode_600(file.path())?;
    file.persist(path)
        .map_err(|error| SecretError::Io(error.error.to_string()))?;
    Ok(())
}

/// Read legacy secrets from `local.json` / `settings_store.json`, store them in
/// the Keychain, and blank the migrated fields once storage succeeds.
///
/// `local.json` may carry `opencode_api_key`, `editor_bearer_token`, or the
/// legacy `token` field. `settings_store.json` may carry the same keys under
/// its top-level `settings` object.
pub fn migrate_legacy_files(
    store: &SecretStore,
    local_json: Option<&Path>,
    settings_store: Option<&Path>,
    scrub_files: bool,
) -> MigrationReport {
    let mut report = MigrationReport::default();

    for (label, path) in [
        ("local.json", local_json),
        ("settings_store.json", settings_store),
    ] {
        let Some(path) = path else { continue };
        if !path.is_file() {
            continue;
        }
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(error) => {
                report.errors.push(format!("{label}: {error}"));
                continue;
            }
        };
        let mut root: Value = match serde_json::from_str(&raw) {
            Ok(value) => value,
            Err(error) => {
                report.errors.push(format!("{label}: {error}"));
                continue;
            }
        };
        let scope = if label == "local.json" {
            root.as_object_mut()
        } else {
            root.as_object_mut()
                .and_then(|object| object.get_mut("settings"))
                .and_then(Value::as_object_mut)
        };
        let Some(scope) = scope else {
            if label == "settings_store.json" {
                // `settings_store.json` without a `settings` object has nothing to migrate.
                continue;
            }
            report
                .errors
                .push(format!("{label}: expected a JSON object"));
            continue;
        };

        let candidates = [
            (OPENCODE_API_KEY, vec![OPENCODE_API_KEY.to_string()]),
            (
                EDITOR_BEARER_TOKEN,
                vec![
                    EDITOR_BEARER_TOKEN.to_string(),
                    // Existing local.json used `token` for the editor bearer.
                    "token".to_string(),
                ],
            ),
        ];

        let mut changed = false;
        for (account, keys) in candidates {
            let Some((_field, secret)) = keys.iter().find_map(|key| {
                scope
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(|value| (key.clone(), value.to_string()))
            }) else {
                continue;
            };
            let existing = store.load(account).ok().flatten();
            if existing.is_none() {
                if let Err(error) = store.store(account, &secret) {
                    report.errors.push(format!("{label}: {error}"));
                    continue;
                }
            }
            // An explicit Keychain value wins over a stale legacy copy, but the
            // plaintext copy is still scrubbed once a Keychain value exists.
            if !report.migrated.contains(&account.to_string()) {
                report.migrated.push(account.to_string());
            }
            if scrub_files {
                for key in &keys {
                    if let Some(slot) = scope.get_mut(key) {
                        *slot = Value::String(String::new());
                        changed = true;
                    }
                }
            }
        }

        if changed && scrub_files {
            match write_private_json(path, &root) {
                Ok(()) => report.scrubbed_files.push(path.display().to_string()),
                Err(error) => report.errors.push(format!("{label}: {error}")),
            }
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_reads_caches_and_deletes_through_backend() {
        let store = SecretStore::memory();
        assert_eq!(store.load(OPENCODE_API_KEY).unwrap(), None);
        store.store(OPENCODE_API_KEY, "  sk-test-value  ").unwrap();
        assert_eq!(
            store.load(OPENCODE_API_KEY).unwrap().as_deref(),
            Some("sk-test-value")
        );
        store.delete(OPENCODE_API_KEY).unwrap();
        assert_eq!(store.load(OPENCODE_API_KEY).unwrap(), None);
    }

    #[test]
    fn rejects_empty_secrets() {
        let store = SecretStore::memory();
        assert!(store.store(EDITOR_BEARER_TOKEN, "   ").is_err());
    }

    #[test]
    fn resolves_keychain_then_env_then_legacy() {
        let store = SecretStore::memory();
        store.store(OPENCODE_API_KEY, "keychain-value").unwrap();
        assert_eq!(
            store
                .resolve(OPENCODE_API_KEY, "HANDY_TEST_MISSING_ENV", Some("legacy"))
                .as_deref(),
            Some("keychain-value")
        );
        assert_eq!(
            store
                .resolve("missing-account", "HANDY_TEST_MISSING_ENV", Some("legacy"))
                .as_deref(),
            Some("legacy")
        );
    }

    #[test]
    fn migration_stores_secrets_and_scrubs_plaintext_files() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("local.json");
        let store_path = dir.path().join("settings_store.json");
        std::fs::write(
            &local,
            serde_json::json!({
                "port": 61966,
                "opencode_api_key": "synthetic-api-key",
                "token": "a".repeat(64),
                "editor_bearer_token": "b".repeat(64),
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            &store_path,
            serde_json::json!({
                "settings": {
                    "editor_bearer_token": "c".repeat(64),
                    "other": 1
                }
            })
            .to_string(),
        )
        .unwrap();

        let store = SecretStore::memory();
        let report = migrate_legacy_files(&store, Some(&local), Some(&store_path), true);
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(report.migrated.contains(&OPENCODE_API_KEY.to_string()));
        assert!(report.migrated.contains(&EDITOR_BEARER_TOKEN.to_string()));
        assert_eq!(
            store.load(OPENCODE_API_KEY).unwrap().as_deref(),
            Some("synthetic-api-key")
        );
        let migrated = store.load(EDITOR_BEARER_TOKEN).unwrap().unwrap();
        assert!(migrated == "b".repeat(64) || migrated == "c".repeat(64));

        let local_text = std::fs::read_to_string(&local).unwrap();
        assert!(!local_text.contains("synthetic-api-key"));
        assert!(!local_text.contains(&"b".repeat(64)));
        assert!(!local_text.contains(&"a".repeat(64)));
        let local_json: Value = serde_json::from_str(&local_text).unwrap();
        assert_eq!(local_json["opencode_api_key"], "");
        assert_eq!(local_json["port"], 61966);

        let settings_text = std::fs::read_to_string(&store_path).unwrap();
        assert!(!settings_text.contains(&"c".repeat(64)));
    }

    #[test]
    fn migration_keeps_existing_keychain_value() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("local.json");
        std::fs::write(
            &local,
            serde_json::json!({ "opencode_api_key": "legacy-value" }).to_string(),
        )
        .unwrap();
        let store = SecretStore::memory();
        store.store(OPENCODE_API_KEY, "keychain-value").unwrap();
        let report = migrate_legacy_files(&store, Some(&local), None, true);
        assert_eq!(
            store.load(OPENCODE_API_KEY).unwrap().as_deref(),
            Some("keychain-value")
        );
        assert!(report.errors.is_empty());
        let scrubbed = std::fs::read_to_string(&local).unwrap();
        assert!(!scrubbed.contains("legacy-value"));
        let parsed: Value = serde_json::from_str(&scrubbed).unwrap();
        assert_eq!(parsed["opencode_api_key"], "");
    }
}
