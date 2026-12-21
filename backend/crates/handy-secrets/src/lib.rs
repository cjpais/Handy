//! Secret storage for the local editor.
//!
//! On macOS secrets live in the login Keychain and are read/written through
//! the native `Security.framework` API, so plaintext secret material never
//! appears in process arguments. Nothing in this module writes a plaintext
//! secret to disk; legacy JSON sources (`local.json`, `settings_store.json`)
//! are only read during an explicit migration. Startup copies secrets into
//! the Keychain without scrubbing so the Python editor can still roll back;
//! scrubbing is reserved for final Python retirement.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const OPENCODE_API_KEY: &str = "opencode_api_key";
pub const EDITOR_BEARER_TOKEN: &str = "editor_bearer_token";
pub const DEFAULT_SERVICE: &str = "com.pais.handy.editor";

static SECRETS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(concat!(
        r"(?i:\bbearer\s+[A-Za-z0-9._+/=-]{20,})|eyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+",
        r"|sk-[A-Za-z0-9_-]{20,}|ghp_[A-Za-z0-9]{20,}|gho_[A-Za-z0-9]{20,}",
        r"|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}"
    ))
    .expect("valid secret patterns")
});

/// Redact each field before formatting it, sharing a placeholder namespace.
pub fn redact_secret_fields<const N: usize>(
    fields: [&str; N],
) -> ([String; N], Vec<(String, String)>) {
    let mut prefix = "__SECRET_".to_owned();
    while fields.iter().any(|field| field.contains(&prefix)) {
        prefix.push('_');
    }
    let mut placeholders = Vec::new();
    let redacted = fields.map(|field| {
        SECRETS
            .replace_all(field, |matched: &regex::Captures<'_>| {
                let placeholder = format!("{}{}__", prefix, placeholders.len());
                placeholders.push((placeholder.clone(), matched[0].to_owned()));
                placeholder
            })
            .into_owned()
    });
    (redacted, placeholders)
}

/// Reject a reply that dropped or rewrote any placeholder.
pub fn restore_secrets(text: &str, placeholders: &[(String, String)]) -> Option<String> {
    if placeholders
        .iter()
        .any(|(placeholder, _)| !text.contains(placeholder))
    {
        return None;
    }
    Some(
        placeholders
            .iter()
            .fold(text.to_owned(), |text, (placeholder, secret)| {
                text.replace(placeholder, secret)
            }),
    )
}

pub fn hide_secrets(text: &str) -> String {
    SECRETS.replace_all(text, "[redacted]").into_owned()
}

/// True when `base_url` points at the local editor listener on loopback `:61966`.
pub fn loopback_port_61966(base_url: &str) -> bool {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return false;
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let Ok(url) = url::Url::parse(&candidate) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    let loopback = host == "localhost" || host == "127.0.0.1" || host == "::1";
    loopback && url.port() == Some(61966)
}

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

/// macOS Keychain access through the native `Security.framework` API.
///
/// Using the framework directly keeps secrets out of process argv (where
/// `/usr/bin/security -w <secret>` would expose them to `ps`) and lets us
/// distinguish `errSecItemNotFound` from real Keychain failures.
#[derive(Debug, Default, Clone)]
pub struct SecurityCliBackend;

#[cfg(target_os = "macos")]
mod macos_keychain {
    use super::{SecretError, SecretResult};
    use std::os::raw::{c_char, c_void};

    type OSStatus = i32;
    type SecKeychainRef = *mut c_void;
    type SecKeychainItemRef = *mut c_void;

    const ERR_SEC_SUCCESS: OSStatus = 0;
    const ERR_SEC_ITEM_NOT_FOUND: OSStatus = -25300;
    const ERR_SEC_DUPLICATE_ITEM: OSStatus = -25299;

    #[link(name = "Security", kind = "framework")]
    extern "C" {
        fn SecKeychainAddGenericPassword(
            keychain: SecKeychainRef,
            service_name_length: u32,
            service_name: *const c_char,
            account_name_length: u32,
            account_name: *const c_char,
            password_length: u32,
            password_data: *const c_void,
            item_ref: *mut SecKeychainItemRef,
        ) -> OSStatus;
        fn SecKeychainFindGenericPassword(
            keychain: SecKeychainRef,
            service_name_length: u32,
            service_name: *const c_char,
            account_name_length: u32,
            account_name: *const c_char,
            password_length: *mut u32,
            password_data: *mut *mut c_void,
            item_ref: *mut SecKeychainItemRef,
        ) -> OSStatus;
        fn SecKeychainItemModifyAttributesAndData(
            item_ref: SecKeychainItemRef,
            attr_list: *const c_void,
            length: u32,
            data: *const c_void,
        ) -> OSStatus;
        fn SecKeychainItemDelete(item_ref: SecKeychainItemRef) -> OSStatus;
        fn SecKeychainItemFreeContent(attr_list: *mut c_void, data: *mut c_void) -> OSStatus;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    struct KeychainItem(SecKeychainItemRef);

    impl KeychainItem {
        fn new(ptr: SecKeychainItemRef) -> Self {
            Self(ptr)
        }

        fn raw(&self) -> SecKeychainItemRef {
            self.0
        }
    }

    impl Drop for KeychainItem {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0 as *const c_void) };
            }
        }
    }

    fn status_error(operation: &str, status: OSStatus) -> SecretError {
        SecretError::Backend(format!("{operation} failed with OSStatus {status}"))
    }

    fn byte_len(value: &str) -> SecretResult<u32> {
        u32::try_from(value.len())
            .map_err(|_| SecretError::Backend("Keychain field is too large".into()))
    }

    fn find_item(
        service: &str,
        account: &str,
    ) -> SecretResult<Option<(Option<Vec<u8>>, KeychainItem)>> {
        let service_len = byte_len(service)?;
        let account_len = byte_len(account)?;
        let mut password_len: u32 = 0;
        let mut password_data: *mut c_void = std::ptr::null_mut();
        let mut item_ref: SecKeychainItemRef = std::ptr::null_mut();
        let status = unsafe {
            SecKeychainFindGenericPassword(
                std::ptr::null_mut(),
                service_len,
                service.as_ptr() as *const c_char,
                account_len,
                account.as_ptr() as *const c_char,
                &mut password_len,
                &mut password_data,
                &mut item_ref,
            )
        };
        if status == ERR_SEC_ITEM_NOT_FOUND {
            if !item_ref.is_null() {
                drop(KeychainItem::new(item_ref));
            }
            return Ok(None);
        }
        if status != ERR_SEC_SUCCESS {
            if !item_ref.is_null() {
                drop(KeychainItem::new(item_ref));
            }
            if !password_data.is_null() {
                unsafe {
                    SecKeychainItemFreeContent(std::ptr::null_mut(), password_data);
                }
            }
            return Err(status_error("SecKeychainFindGenericPassword", status));
        }
        let item = KeychainItem::new(item_ref);
        let mut data = None;
        if !password_data.is_null() {
            if password_len > 0 {
                let bytes = unsafe {
                    std::slice::from_raw_parts(password_data as *const u8, password_len as usize)
                };
                data = Some(bytes.to_vec());
            }
            let free_status =
                unsafe { SecKeychainItemFreeContent(std::ptr::null_mut(), password_data) };
            if free_status != ERR_SEC_SUCCESS {
                return Err(status_error("SecKeychainItemFreeContent", free_status));
            }
        }
        Ok(Some((data, item)))
    }

    pub(super) fn get(service: &str, account: &str) -> SecretResult<Option<String>> {
        let Some((data, _item)) = find_item(service, account)? else {
            return Ok(None);
        };
        let value = data
            .map(|bytes| String::from_utf8_lossy(&bytes).to_string())
            .unwrap_or_default();
        Ok((!value.is_empty()).then_some(value))
    }

    pub(super) fn set(service: &str, account: &str, secret: &str) -> SecretResult<()> {
        if secret.is_empty() {
            return Err(SecretError::Backend(
                "refusing to store an empty secret".into(),
            ));
        }
        let service_len = byte_len(service)?;
        let account_len = byte_len(account)?;
        let secret_len = byte_len(secret)?;
        let mut item_ref: SecKeychainItemRef = std::ptr::null_mut();
        let add_status = unsafe {
            SecKeychainAddGenericPassword(
                std::ptr::null_mut(),
                service_len,
                service.as_ptr() as *const c_char,
                account_len,
                account.as_ptr() as *const c_char,
                secret_len,
                secret.as_ptr() as *const c_void,
                &mut item_ref,
            )
        };
        let added_item = KeychainItem::new(item_ref);
        if add_status == ERR_SEC_SUCCESS {
            return Ok(());
        }
        if add_status != ERR_SEC_DUPLICATE_ITEM {
            return Err(status_error("SecKeychainAddGenericPassword", add_status));
        }
        drop(added_item);
        let Some((_data, existing)) = find_item(service, account)? else {
            return Err(SecretError::Backend(
                "Keychain reported a duplicate item that could not be found".into(),
            ));
        };
        let modify_status = unsafe {
            SecKeychainItemModifyAttributesAndData(
                existing.raw(),
                std::ptr::null(),
                secret_len,
                secret.as_ptr() as *const c_void,
            )
        };
        if modify_status == ERR_SEC_SUCCESS {
            Ok(())
        } else {
            Err(status_error(
                "SecKeychainItemModifyAttributesAndData",
                modify_status,
            ))
        }
    }

    pub(super) fn delete(service: &str, account: &str) -> SecretResult<()> {
        let Some((_data, item)) = find_item(service, account)? else {
            return Ok(());
        };
        let status = unsafe { SecKeychainItemDelete(item.raw()) };
        if status == ERR_SEC_SUCCESS || status == ERR_SEC_ITEM_NOT_FOUND {
            Ok(())
        } else {
            Err(status_error("SecKeychainItemDelete", status))
        }
    }
}

impl KeychainBackend for SecurityCliBackend {
    fn get(&self, service: &str, account: &str) -> SecretResult<Option<String>> {
        #[cfg(target_os = "macos")]
        {
            macos_keychain::get(service, account)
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
            macos_keychain::set(service, account, secret)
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
            macos_keychain::delete(service, account)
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
        #[cfg(test)]
        {
            // Never touch the developer's login Keychain from unit tests.
            // Ad-hoc `handy_app_lib-<hash>` test binaries get a new hash on
            // every rebuild, so legacy SecKeychain ACL approvals never stick.
            Self::memory()
        }
        #[cfg(not(test))]
        {
            Self::with_backend(DEFAULT_SERVICE, Arc::new(SecurityCliBackend))
        }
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

fn json_string_at<'a>(root: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut value = root;
    for key in path {
        value = value.get(*key)?;
    }
    value.as_str()
}

fn json_clear_at(root: &mut Value, path: &[&str]) -> bool {
    let Some((last, parents)) = path.split_last() else {
        return false;
    };
    let mut current = root;
    for key in parents {
        let Some(object) = current.as_object_mut() else {
            return false;
        };
        let Some(child) = object.get_mut(*key) else {
            return false;
        };
        current = child;
    }
    let Some(object) = current.as_object_mut() else {
        return false;
    };
    let Some(slot) = object.get_mut(*last) else {
        return false;
    };
    if slot.as_str() == Some("") {
        return false;
    }
    *slot = Value::String(String::new());
    true
}

fn provider_entries(root: &Value) -> Option<&Vec<Value>> {
    root.get("settings")
        .and_then(|settings| settings.get("post_process_providers"))
        .or_else(|| root.get("post_process_providers"))
        .and_then(Value::as_array)
}

/// True when `settings_store.json` identifies `custom` as the local editor.
/// Unrelated third-party `custom` API keys must never be treated as the
/// editor bearer.
pub fn custom_provider_is_editor(root: &Value) -> bool {
    let Some(providers) = provider_entries(root) else {
        return false;
    };
    providers.iter().any(|provider| {
        if provider.get("id").and_then(Value::as_str) != Some("custom") {
            return false;
        }
        if provider
            .get("is_editor_provider")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return true;
        }
        provider
            .get("base_url")
            .and_then(Value::as_str)
            .is_some_and(loopback_port_61966)
    })
}

fn settings_editor_bearer_paths(root: &Value) -> Vec<Vec<&'static str>> {
    let mut paths = vec![vec!["settings", "editor_bearer_token"]];
    if custom_provider_is_editor(root) {
        paths.push(vec!["settings", "post_process_api_keys", "custom"]);
        paths.push(vec!["post_process_api_keys", "custom"]);
    }
    paths
}

/// Read legacy secrets from `local.json` / `settings_store.json` and store them
/// in the Keychain. When `scrub_legacy` is true, blank the migrated fields once
/// storage succeeds. Startup copies with `scrub_legacy = false` so Python
/// rollback still has the original files.
///
/// `local.json` may carry `opencode_api_key`, `editor_bearer_token`, or the
/// legacy `token` field. `settings_store.json` may carry the same keys under
/// its top-level `settings` object. The legacy `post_process_api_keys.custom`
/// copy is migrated only when the `custom` provider is actually the local
/// editor.
pub fn migrate_legacy_files(
    store: &SecretStore,
    local_json: Option<&Path>,
    settings_store: Option<&Path>,
    scrub_legacy: bool,
) -> MigrationReport {
    let mut report = MigrationReport {
        migrated: Vec::new(),
        scrubbed_files: Vec::new(),
        errors: Vec::new(),
    };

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
        if !root.is_object() {
            if label == "local.json" {
                report
                    .errors
                    .push(format!("{label}: expected a JSON object"));
            }
            continue;
        }

        let candidates: Vec<(&str, Vec<Vec<&str>>)> = if label == "local.json" {
            vec![
                (OPENCODE_API_KEY, vec![vec!["opencode_api_key"]]),
                (
                    EDITOR_BEARER_TOKEN,
                    vec![
                        vec!["editor_bearer_token"],
                        // Existing local.json used `token` for the editor bearer.
                        vec!["token"],
                        vec!["post_process_api_keys", "custom"],
                    ],
                ),
            ]
        } else {
            vec![
                (OPENCODE_API_KEY, vec![vec!["settings", "opencode_api_key"]]),
                (EDITOR_BEARER_TOKEN, settings_editor_bearer_paths(&root)),
            ]
        };

        let mut changed = false;
        for (account, paths) in candidates {
            let secret = paths.iter().find_map(|path| {
                json_string_at(&root, path)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            });
            let Some(secret) = secret else {
                continue;
            };
            let existing = match store.load(account) {
                Ok(existing) => existing,
                Err(error) => {
                    // Never scrub or overwrite a real Keychain secret when
                    // lookup failed for a transient backend reason.
                    report.errors.push(format!("{label}: {error}"));
                    continue;
                }
            };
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
            if scrub_legacy {
                for path in &paths {
                    if json_clear_at(&mut root, path) {
                        changed = true;
                    }
                }
            }
        }

        if changed && scrub_legacy {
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

    #[test]
    fn migration_migrates_and_scrubs_nested_and_top_level_custom_keys() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("settings_store.json");
        let nested_secret = "c".repeat(64);
        std::fs::write(
            &nested,
            serde_json::json!({
                "settings": {
                    "post_process_api_keys": { "custom": nested_secret, "openai": "sk-other" },
                    "post_process_providers": [{
                        "id": "custom",
                        "base_url": "http://127.0.0.1:61966/v1",
                        "is_editor_provider": true
                    }],
                    "opencode_api_key": "nested-opencode",
                }
            })
            .to_string(),
        )
        .unwrap();
        let store = SecretStore::memory();
        let report = migrate_legacy_files(&store, None, Some(&nested), true);
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(
            store.load(EDITOR_BEARER_TOKEN).unwrap().as_deref(),
            Some(nested_secret.as_str())
        );
        assert_eq!(
            store.load(OPENCODE_API_KEY).unwrap().as_deref(),
            Some("nested-opencode")
        );
        let text = std::fs::read_to_string(&nested).unwrap();
        assert!(!text.contains(&nested_secret));
        assert!(!text.contains("nested-opencode"));
        assert!(text.contains("sk-other"));
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["settings"]["post_process_api_keys"]["custom"], "");

        let top = dir.path().join("top.json");
        let top_secret = "e".repeat(64);
        std::fs::write(
            &top,
            serde_json::json!({
                "post_process_api_keys": { "custom": top_secret },
                "post_process_providers": [{
                    "id": "custom",
                    "base_url": "http://localhost:61966/v1"
                }]
            })
            .to_string(),
        )
        .unwrap();
        let top_store = SecretStore::memory();
        let top_report = migrate_legacy_files(&top_store, None, Some(&top), true);
        assert!(top_report.errors.is_empty(), "{top_report:?}");
        assert_eq!(
            top_store.load(EDITOR_BEARER_TOKEN).unwrap().as_deref(),
            Some(top_secret.as_str())
        );
        let top_text = std::fs::read_to_string(&top).unwrap();
        assert!(!top_text.contains(&top_secret));
    }

    struct FailingBackend {
        fail_get: bool,
        fail_delete: bool,
    }

    impl KeychainBackend for FailingBackend {
        fn get(&self, _service: &str, _account: &str) -> SecretResult<Option<String>> {
            if self.fail_get {
                Err(SecretError::Backend("keychain locked".into()))
            } else {
                Ok(None)
            }
        }

        fn set(&self, _service: &str, _account: &str, _secret: &str) -> SecretResult<()> {
            Ok(())
        }

        fn delete(&self, _service: &str, _account: &str) -> SecretResult<()> {
            if self.fail_delete {
                Err(SecretError::Backend("delete denied".into()))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn backend_errors_abort_migration_scrub_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("local.json");
        std::fs::write(
            &local,
            serde_json::json!({ "opencode_api_key": "legacy-secret" }).to_string(),
        )
        .unwrap();
        let store = SecretStore::with_backend(
            DEFAULT_SERVICE,
            Arc::new(FailingBackend {
                fail_get: true,
                fail_delete: true,
            }),
        );
        let report = migrate_legacy_files(&store, Some(&local), None, true);
        assert!(!report.errors.is_empty());
        assert!(!report.migrated.contains(&OPENCODE_API_KEY.to_string()));
        let text = std::fs::read_to_string(&local).unwrap();
        assert!(text.contains("legacy-secret"));
        assert!(store.delete(OPENCODE_API_KEY).is_err());
    }

    #[test]
    fn migration_leaves_unrelated_custom_api_keys_alone() {
        let dir = tempfile::tempdir().unwrap();
        let store_path = dir.path().join("settings_store.json");
        let third_party = "sk-third-party-custom-key";
        std::fs::write(
            &store_path,
            serde_json::json!({
                "settings": {
                    "post_process_api_keys": { "custom": third_party, "openai": "sk-other" },
                    "post_process_providers": [{
                        "id": "custom",
                        "base_url": "http://localhost:11434/v1",
                        "is_editor_provider": false
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();
        let store = SecretStore::memory();
        let report = migrate_legacy_files(&store, None, Some(&store_path), true);
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(store.load(EDITOR_BEARER_TOKEN).unwrap(), None);
        let text = std::fs::read_to_string(&store_path).unwrap();
        assert!(text.contains(third_party));
        assert!(text.contains("sk-other"));
    }

    #[test]
    fn startup_copy_does_not_scrub_legacy_files() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("local.json");
        std::fs::write(
            &local,
            serde_json::json!({
                "opencode_api_key": "synthetic-api-key",
                "token": "a".repeat(64),
            })
            .to_string(),
        )
        .unwrap();
        let store = SecretStore::memory();
        let report = migrate_legacy_files(&store, Some(&local), None, false);
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(report.scrubbed_files.is_empty());
        assert_eq!(
            store.load(OPENCODE_API_KEY).unwrap().as_deref(),
            Some("synthetic-api-key")
        );
        let text = std::fs::read_to_string(&local).unwrap();
        assert!(text.contains("synthetic-api-key"));
        assert!(text.contains(&"a".repeat(64)));
    }
}
