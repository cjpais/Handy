//! Runtime handle that owns the in-process editor and the optional Glasshouse
//! compatibility listener. Handy always manages this in engine state so settings
//! can start or stop the native editor without restarting the app.

use super::glasshouse_compat::GlasshouseServer;
use super::hook_pipeline::{metrics_event, HookPipeline};
use super::{EditorService, PreviewOutcome};
use crate::runtime::Backend as EngineContext;
use crate::secrets::{migrate_legacy_files, SecretStore};
use crate::settings::{get_settings, AppSettings, SETTINGS_STORE_PATH};
use log::{info, warn};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Mutex;

struct RuntimeInner {
    service: Option<Arc<EditorService>>,
    server: Option<GlasshouseServer>,
    migrated: bool,
}

/// Always-managed handle for the native editor. The Python `LocalEditor`
/// stays untouched until `native_editor_enabled` is turned on.
pub struct EditorRuntime {
    inner: Mutex<RuntimeInner>,
    secret_store: SecretStore,
}

impl Default for EditorRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl EditorRuntime {
    pub fn new() -> Self {
        Self::with_secret_store(SecretStore::system_default())
    }

    pub fn with_secret_store(secret_store: SecretStore) -> Self {
        Self {
            inner: Mutex::new(RuntimeInner {
                service: None,
                server: None,
                migrated: false,
            }),
            secret_store,
        }
    }

    pub async fn service(&self) -> Option<Arc<EditorService>> {
        self.inner.lock().await.service.clone()
    }

    pub async fn compat_running(&self) -> bool {
        self.inner.lock().await.server.is_some()
    }

    pub async fn status_json(&self, settings: &AppSettings) -> Value {
        let inner = self.inner.lock().await;
        let mut status = json!({
            "native_editor_enabled": settings.native_editor_enabled,
            "compat_port": settings.native_editor_compat_port,
            "compat_running": inner.server.is_some(),
            "service_running": inner.service.is_some(),
        });
        if let Some(service) = inner.service.as_ref() {
            if let Some(object) = status.as_object_mut() {
                object.insert("editor".into(), service.status());
                if let Some(server) = inner.server.as_ref() {
                    object.insert("bound_port".into(), json!(server.port()));
                }
            }
        }
        status
    }

    /// Start or stop the native editor to match current settings.
    pub async fn reconcile(&self, app: &EngineContext) {
        let _ = self.reconcile_checked(app).await;
    }

    pub async fn reconcile_checked(&self, app: &EngineContext) -> Result<(), String> {
        let settings = get_settings(app);
        let Ok(app_data) = crate::portable::app_data_dir(app) else {
            let msg = "Native editor reconcile skipped: app data directory unavailable".to_string();
            warn!("{msg}");
            return Err(msg);
        };
        self.reconcile_with_paths_checked(&app_data, &settings)
            .await
    }

    pub async fn shutdown(&self) {
        let mut inner = self.inner.lock().await;
        stop_locked(&mut inner).await;
    }

    pub async fn reconcile_with_paths(&self, app_data: &Path, settings: &AppSettings) {
        let _ = self.reconcile_with_paths_checked(app_data, settings).await;
    }

    pub async fn reconcile_with_paths_checked(
        &self,
        app_data: &Path,
        settings: &AppSettings,
    ) -> Result<(), String> {
        let mut inner = self.inner.lock().await;
        if !settings.native_editor_enabled {
            stop_locked(&mut inner).await;
            return Ok(());
        }

        if !inner.migrated {
            migrate_secrets(&self.secret_store, app_data, false);
            inner.migrated = true;
        }

        if inner.service.is_none() {
            match EditorService::load_from_app_data_with_policy(
                app_data,
                Some(self.secret_store.clone()),
                settings.privacy_mode_ram_only,
                settings.redact_secrets_before_llm,
            ) {
                Ok(service) => {
                    service.set_translation_disabled(!settings.native_editor_translation_enabled);
                    inner.service = Some(Arc::new(service));
                }
                Err(error) => {
                    let msg = format!("Native editor failed to load: {error}");
                    warn!("{msg}");
                    stop_locked(&mut inner).await;
                    return Err(msg);
                }
            }
        } else if let Some(service) = inner.service.as_ref() {
            service.apply_host_policy(
                settings.privacy_mode_ram_only,
                settings.redact_secrets_before_llm,
            );
            service.set_translation_disabled(!settings.native_editor_translation_enabled);
        }

        let wanted_port = settings.native_editor_compat_port;
        let current_port = inner.server.as_ref().map(GlasshouseServer::port);
        if wanted_port == 0 {
            if let Some(server) = inner.server.take() {
                server.shutdown().await;
            }
            return Ok(());
        }
        if current_port == Some(wanted_port) {
            return Ok(());
        }
        if let Some(server) = inner.server.take() {
            server.shutdown().await;
        }
        let Some(service) = inner.service.clone() else {
            return Err("Native editor service is not loaded".into());
        };
        match GlasshouseServer::start(service, wanted_port).await {
            Ok(server) => {
                info!(
                    "Native editor Glasshouse listener bound on 127.0.0.1:{}",
                    server.port()
                );
                inner.server = Some(server);
                Ok(())
            }
            Err(error) => {
                let msg = format!(
                    "Native editor Glasshouse listener failed to bind 127.0.0.1:{wanted_port}: {error}"
                );
                warn!("{msg}");
                Err(msg)
            }
        }
    }

    /// Run the transcription hook in-process and apply editor side effects
    /// without spawning `hooks/transcription` or posting to localhost.
    pub async fn apply_hook(&self, app_data: &Path, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        let service = self.service().await;
        let result = if let Some(service) = service.as_ref() {
            service.hook_pipeline.process_native(text, None)
        } else {
            HookPipeline::new(app_data.join("hooks")).process_native(text, None)
        };
        if let Some(service) = service {
            let event = metrics_event(&result);
            let _ = service.memory.exchange(Some(&event));
            service
                .handle_voice_register(&result.text, Instant::now())
                .await;
        }
        result.text
    }

    pub async fn post_process(&self, model: &str, content: &str) -> Result<String, String> {
        self.post_process_with_mode(model, content, None).await
    }

    pub async fn post_process_with_mode(
        &self,
        model: &str,
        content: &str,
        mode: Option<&str>,
    ) -> Result<String, String> {
        let Some(service) = self.service().await else {
            return Err("native editor is not running".into());
        };
        match service
            .handle_chat_completion_with_mode(Instant::now(), model, content, mode)
            .await
        {
            Ok(response) => response
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|choices| choices.first())
                .and_then(|choice| choice.get("message"))
                .and_then(|message| message.get("content"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| "native editor returned no content".into()),
            Err(()) => Err("native editor post-processing failed".into()),
        }
    }

    pub async fn process_service_text(&self, text: &str, mode: &str) -> Result<String, String> {
        let Some(service) = self.service().await else {
            return Err("native editor is not running".into());
        };
        service.process_service_text(text, mode).await
    }

    pub async fn live_preview(&self, text: &str) -> PreviewOutcome {
        let Some(service) = self.service().await else {
            return PreviewOutcome::Empty204;
        };
        service.handle_live_preview(text, Some("")).await
    }

    pub async fn warm_connection(&self) {
        if let Some(service) = self.service().await {
            service.warm_connection().await;
        }
    }

    pub async fn speculative_rewrite(&self, content: &str) {
        if let Some(service) = self.service().await {
            service.speculative_rewrite(content).await;
        }
    }

    pub async fn cancel_speculative(&self) {
        if let Some(service) = self.service().await {
            service.cancel_speculative();
        }
    }
}

async fn stop_locked(inner: &mut RuntimeInner) {
    if let Some(server) = inner.server.take() {
        server.shutdown().await;
    }
    if let Some(service) = inner.service.take() {
        service.clear_session_file();
    }
}

fn migrate_secrets(store: &SecretStore, app_data: &Path, scrub_legacy: bool) {
    let local_json = app_data.join("LocalEditor").join("local.json");
    let settings_store = settings_store_path(app_data);
    let report = migrate_legacy_files(
        store,
        Some(local_json.as_path()),
        Some(settings_store.as_path()),
        scrub_legacy,
    );
    if !report.errors.is_empty() {
        warn!(
            "Native editor secret migration finished with errors: {}",
            report.errors.join("; ")
        );
    } else if !report.migrated.is_empty() {
        info!(
            "Native editor migrated {} secret(s) into the Keychain",
            report.migrated.len()
        );
    }
}

fn settings_store_path(app_data: &Path) -> PathBuf {
    let stored = crate::portable::store_path(SETTINGS_STORE_PATH);
    if stored.is_absolute() {
        stored
    } else {
        app_data.join(stored)
    }
}

/// Look up the managed runtime, if Handy has finished setup.
pub fn runtime_from_app(app: &EngineContext) -> Option<Arc<EditorRuntime>> {
    app.try_state::<Arc<EditorRuntime>>()
        .map(|state| Arc::clone(state))
}

pub async fn reconcile_from_app(app: &EngineContext) {
    if let Some(runtime) = runtime_from_app(app) {
        runtime.reconcile(app).await;
    }
}

pub async fn reconcile_from_app_checked(app: &EngineContext) -> Result<(), String> {
    if let Some(runtime) = runtime_from_app(app) {
        runtime.reconcile_checked(app).await
    } else {
        Ok(())
    }
}

pub fn spawn_reconcile(app: EngineContext) {
    crate::runtime::spawn(async move {
        reconcile_from_app(&app).await;
    });
}

/// Copy legacy secrets into the Keychain and blank the plaintext copies.
/// Used when the Python editor is retired; startup migration never scrubs.
pub fn scrub_legacy_secrets(app: &EngineContext) {
    let Ok(app_data) = crate::portable::app_data_dir(app) else {
        warn!("Native editor secret scrub skipped: app data directory unavailable");
        return;
    };
    let store = runtime_from_app(app)
        .map(|runtime| runtime.secret_store.clone())
        .unwrap_or_else(SecretStore::system_default);
    migrate_secrets(&store, &app_data, false);
    let local_json = app_data.join("LocalEditor").join("local.json");
    let report = migrate_legacy_files(&store, Some(local_json.as_path()), None, true);
    if !report.errors.is_empty() {
        warn!(
            "Native editor legacy file scrub finished with errors: {}",
            report.errors.join("; ")
        );
    }
    scrub_settings_store(app);
}

fn scrub_settings_store(app: &EngineContext) {
    let mut settings = get_settings(app);
    let custom_is_editor = settings
        .post_process_provider("custom")
        .is_some_and(|provider| provider.is_editor_target());
    if custom_is_editor {
        settings
            .post_process_api_keys
            .insert("custom".to_string(), String::new());
        crate::settings::write_settings(app, settings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::get_default_settings;

    fn test_runtime() -> EditorRuntime {
        EditorRuntime::with_secret_store(SecretStore::memory())
    }

    #[tokio::test]
    async fn disabled_runtime_does_not_start_service_or_listener() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = test_runtime();
        let settings = get_default_settings();
        assert!(!settings.native_editor_enabled);
        runtime.reconcile_with_paths(dir.path(), &settings).await;
        assert!(runtime.service().await.is_none());
        assert!(!runtime.compat_running().await);
        let status = runtime.status_json(&settings).await;
        assert_eq!(status["native_editor_enabled"], false);
        assert_eq!(status["compat_running"], false);
        assert_eq!(status["compat_port"], 61966);
    }

    #[tokio::test]
    async fn enabled_runtime_starts_and_stops_compat_listener() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("LocalEditor")).unwrap();
        std::fs::create_dir_all(dir.path().join("hooks")).unwrap();
        let runtime = test_runtime();
        let mut settings = get_default_settings();
        settings.native_editor_enabled = true;
        settings.native_editor_compat_port = 0;
        runtime.reconcile_with_paths(dir.path(), &settings).await;
        assert!(runtime.service().await.is_some());
        assert!(!runtime.compat_running().await);

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        settings.native_editor_compat_port = port;
        runtime.reconcile_with_paths(dir.path(), &settings).await;
        assert!(runtime.compat_running().await);
        let status = runtime.status_json(&settings).await;
        assert_eq!(status["compat_running"], true);
        assert_eq!(status["bound_port"], port);

        settings.native_editor_enabled = false;
        runtime.reconcile_with_paths(dir.path(), &settings).await;
        assert!(runtime.service().await.is_none());
        assert!(!runtime.compat_running().await);
    }

    #[tokio::test]
    async fn native_hook_rewrites_without_http() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("hooks")).unwrap();
        let runtime = test_runtime();
        let mut settings = get_default_settings();
        settings.native_editor_enabled = true;
        settings.native_editor_compat_port = 0;
        runtime.reconcile_with_paths(dir.path(), &settings).await;
        let out = runtime.apply_hook(dir.path(), "эм, проверь логи").await;
        assert_eq!(out, "Проверь логи");
    }

    #[tokio::test]
    async fn missing_legacy_secret_files_do_not_fail_reconcile() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = test_runtime();
        let mut settings = get_default_settings();
        settings.native_editor_enabled = true;
        settings.native_editor_compat_port = 0;
        runtime.reconcile_with_paths(dir.path(), &settings).await;
        assert!(runtime.service().await.is_some());
    }

    #[tokio::test]
    async fn ram_only_disables_transcript_disk_writes() {
        let dir = tempfile::tempdir().unwrap();
        let editor_dir = dir.path().join("LocalEditor");
        std::fs::create_dir_all(&editor_dir).unwrap();
        std::fs::create_dir_all(dir.path().join("hooks")).unwrap();
        std::fs::write(
            editor_dir.join("local.json"),
            serde_json::json!({ "persist_cache": true, "port": 61966 }).to_string(),
        )
        .unwrap();
        let runtime = test_runtime();
        let mut settings = get_default_settings();
        settings.native_editor_enabled = true;
        settings.native_editor_compat_port = 0;
        settings.privacy_mode_ram_only = true;
        runtime.reconcile_with_paths(dir.path(), &settings).await;
        let service = runtime.service().await.expect("service");
        service.edit_cache.put("clear", "привет", "Привет");
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!editor_dir.join("edit_cache.json").exists());
        runtime.shutdown().await;
    }

    #[tokio::test]
    async fn occupied_compat_port_does_not_publish_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let ticket_dir = dir.path().join("dist");
        std::fs::create_dir_all(&ticket_dir).unwrap();
        std::fs::create_dir_all(dir.path().join("LocalEditor")).unwrap();
        std::fs::create_dir_all(dir.path().join("hooks")).unwrap();
        std::fs::write(
            dir.path().join("LocalEditor").join("local.json"),
            serde_json::json!({ "ticket_dir": ticket_dir.to_string_lossy() }).to_string(),
        )
        .unwrap();
        let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = occupied.local_addr().unwrap().port();
        let session_file = ticket_dir.join("handy-session.json");
        std::fs::write(&session_file, r#"{"token":"python-session"}"#).unwrap();

        let runtime = test_runtime();
        let mut settings = get_default_settings();
        settings.native_editor_enabled = true;
        settings.native_editor_compat_port = port;
        runtime.reconcile_with_paths(dir.path(), &settings).await;
        assert!(runtime.service().await.is_some());
        assert!(!runtime.compat_running().await);
        let kept = std::fs::read_to_string(&session_file).unwrap();
        assert!(kept.contains("python-session"));
        runtime.shutdown().await;
        drop(occupied);
    }
}
