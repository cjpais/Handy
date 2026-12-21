//! Core Rust port of the local editor service (`LocalEditor`) and the active
//! `hooks/transcription` pipeline.

pub mod cache;
pub mod context;
pub mod glasshouse_compat;
pub mod glossary;
pub mod hook_pipeline;
pub mod opencode;
pub mod prompts;
pub mod route;
pub mod runtime;

pub use runtime::EditorRuntime;

use crate::secrets::{SecretStore, EDITOR_BEARER_TOKEN, OPENCODE_API_KEY};
use cache::{
    CancellationToken, EditCache, MemoryExchange, PrerouteTracker, PreviewCoordinator, PromptCache,
    TranslateCache,
};
use context::{
    elapsed_ms, expand_tilde, has_cyrillic, split_handy_context, AsrHints, ContextConfig,
    ContextService, OriginalsStore, RecentTurns, StageStore, WorkspaceTerms,
};
use hook_pipeline::{
    apply_personal_rules, frontmost_bundle_id, profile_text, read_personal_state, HookPipeline,
};
use opencode::{DegradedFallbackBackend, LlmBackend, OpenCodeBackend, OpenCodeConfig};
use route::{Registration, RouteHandoff, RouteResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use once_cell::sync::Lazy;
use regex::Regex;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct EditorConfig {
    pub port: u16,
    pub model: String,
    pub token: Option<String>,
    pub prompt_backend: Option<String>,
    pub post_process_backend: Option<String>,
    pub post_process_mode: Option<String>,
    pub post_process_app_modes: HashMap<String, String>,
    pub notify_original_on_translate: Option<bool>,
    pub translate_model: Option<String>,
    pub opencode_model: Option<String>,
    pub opencode_modes: Option<Vec<String>>,
    pub opencode_timeout: Option<f64>,
    pub opencode_api_key: Option<String>,
    pub opencode_base_url: Option<String>,
    pub opencode_reasoning: Option<String>,
    pub opencode_fewshots: Option<bool>,
    pub opencode_bin: Option<String>,
    pub translate_backend: Option<String>,
    pub lazy_local_model: Option<bool>,
    pub idle_unload_seconds: Option<u64>,
    pub route_backend: Option<String>,
    pub route_min_confidence: Option<f64>,
    pub bg_prompt_enabled: Option<bool>,
    pub persist_cache: Option<bool>,
    pub ticket_dir: Option<String>,
    pub origin: Option<String>,
    pub context_roots: Vec<String>,
    pub projects_dir: Option<String>,
    pub kb_projects_dir: Option<String>,
    pub direct_slash_commands: Option<bool>,
    pub preroute_without_ticket: Option<bool>,
    pub preroute_only_t3: Option<bool>,
    pub t3_bundle_id: Option<String>,
    pub live_preview_translate_enabled: Option<bool>,
    pub live_preview_timeout: Option<f64>,
    pub live_preview_mlx_timeout: Option<f64>,
    pub live_preview_allow_cold_load: Option<bool>,
    pub editor_bearer_token: Option<String>,
    pub asr_hints_path: Option<String>,
    pub server_log_enabled: Option<bool>,
    pub evolve_enabled: Option<bool>,
}

impl Default for EditorConfig {
    fn default() -> Self {
        Self {
            port: 61966,
            model: "Qwen3-4B-Instruct-2507-4bit".into(),
            token: None,
            prompt_backend: None,
            post_process_backend: None,
            post_process_mode: None,
            post_process_app_modes: HashMap::new(),
            notify_original_on_translate: None,
            translate_model: None,
            opencode_model: None,
            opencode_modes: None,
            opencode_timeout: None,
            opencode_api_key: None,
            opencode_base_url: None,
            opencode_reasoning: None,
            opencode_fewshots: None,
            opencode_bin: None,
            translate_backend: None,
            lazy_local_model: None,
            idle_unload_seconds: None,
            route_backend: None,
            route_min_confidence: None,
            bg_prompt_enabled: None,
            persist_cache: None,
            ticket_dir: None,
            origin: None,
            context_roots: Vec::new(),
            projects_dir: None,
            kb_projects_dir: None,
            direct_slash_commands: None,
            preroute_without_ticket: None,
            preroute_only_t3: None,
            t3_bundle_id: None,
            live_preview_translate_enabled: None,
            live_preview_timeout: None,
            live_preview_mlx_timeout: None,
            live_preview_allow_cold_load: None,
            editor_bearer_token: None,
            asr_hints_path: None,
            server_log_enabled: None,
            evolve_enabled: None,
        }
    }
}

impl EditorConfig {
    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path).map_err(|error| error.to_string())?;
        serde_json::from_str::<Self>(&raw).map_err(|error| error.to_string())
    }

    pub fn prompt_backend(&self) -> &str {
        self.prompt_backend.as_deref().unwrap_or("local")
    }

    pub fn post_process_backend(&self) -> &str {
        self.post_process_backend.as_deref().unwrap_or("local")
    }

    pub fn route_backend(&self) -> &str {
        self.route_backend.as_deref().unwrap_or("local")
    }

    pub fn origin(&self) -> String {
        self.origin
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "http://127.0.0.1".to_string())
    }

    pub fn lazy_local_model(&self) -> bool {
        self.lazy_local_model.unwrap_or(true)
    }

    pub fn persist_cache(&self) -> bool {
        self.persist_cache.unwrap_or(false)
    }

    pub fn bg_prompt_enabled(&self) -> bool {
        self.bg_prompt_enabled.unwrap_or(false)
    }

    pub fn notify_original_on_translate(&self) -> bool {
        self.notify_original_on_translate.unwrap_or(false)
    }

    pub fn preroute_without_ticket(&self) -> bool {
        self.preroute_without_ticket.unwrap_or(false)
    }

    pub fn preroute_only_t3(&self) -> bool {
        self.preroute_only_t3.unwrap_or(true)
    }

    pub fn live_preview_allow_cold_load(&self) -> bool {
        self.live_preview_allow_cold_load.unwrap_or(false)
    }

    pub fn live_preview_translate_enabled(&self) -> bool {
        self.live_preview_translate_enabled.unwrap_or(false)
    }

    pub fn direct_slash_commands(&self) -> bool {
        self.direct_slash_commands.unwrap_or(false)
    }
}

#[derive(Debug, Clone)]
pub struct EditorPaths {
    pub base_dir: PathBuf,
    pub hooks_dir: PathBuf,
}

impl EditorPaths {
    pub fn from_app_data(app_data_dir: &Path) -> Self {
        Self {
            base_dir: app_data_dir.join("LocalEditor"),
            hooks_dir: app_data_dir.join("hooks"),
        }
    }

    pub fn new(base_dir: impl Into<PathBuf>, hooks_dir: impl Into<PathBuf>) -> Self {
        Self {
            base_dir: base_dir.into(),
            hooks_dir: hooks_dir.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PreviewOutcome {
    Empty204,
    Busy409,
    Json(Value),
}

struct BgState {
    key: Option<(String, String)>,
    cancel: Option<CancellationToken>,
    done: Option<Arc<AtomicBool>>,
    cancelled: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PromptResponse {
    Text(String),
    NotFound,
}

pub struct EditorService {
    config: RwLock<EditorConfig>,
    pub paths: EditorPaths,
    pub session_token: String,
    pub bearer_token: String,
    pub origin: String,
    authority: RwLock<String>,
    secret_store: SecretStore,
    pub context: ContextService,
    pub stages: StageStore,
    pub workspace: WorkspaceTerms,
    pub recent_turns: RecentTurns,
    pub originals: OriginalsStore,
    pub asr_hints: AsrHints,
    pub handoff: RouteHandoff,
    pub edit_cache: EditCache,
    pub prompt_cache: PromptCache,
    pub translate_cache: TranslateCache,
    pub preview: PreviewCoordinator,
    pub preroute: PrerouteTracker,
    pub memory: MemoryExchange,
    pub backend: Arc<dyn LlmBackend>,
    pub local_backend: Arc<dyn LlmBackend>,
    pub hook_pipeline: HookPipeline,
    pub model_gate: Arc<Semaphore>,
    local_model_loaded: AtomicBool,
    ram_only: AtomicBool,
    redact_secrets: AtomicBool,
    bg: Mutex<BgState>,
    preroute_timer: AtomicU64,
}

impl EditorService {
    pub fn new(config: EditorConfig, paths: EditorPaths, secret_store: SecretStore) -> Self {
        Self::new_with_local_backend(config, paths, secret_store, None)
    }

    pub fn new_with_local_backend(
        config: EditorConfig,
        paths: EditorPaths,
        secret_store: SecretStore,
        local_backend: Option<Arc<dyn LlmBackend>>,
    ) -> Self {
        Self::try_new_with_local_backend(config, paths, secret_store, local_backend, false)
            .expect("OS randomness is unavailable")
    }

    fn try_new_with_local_backend(
        mut config: EditorConfig,
        paths: EditorPaths,
        secret_store: SecretStore,
        local_backend: Option<Arc<dyn LlmBackend>>,
        ram_only: bool,
    ) -> Result<Self, String> {
        let asr_hints_path = config
            .asr_hints_path
            .as_deref()
            .filter(|path| !path.trim().is_empty())
            .map(expand_tilde)
            .unwrap_or_else(|| paths.base_dir.join("asr_hints.json"));
        if config.asr_hints_path.is_none() {
            config.asr_hints_path = Some(asr_hints_path.to_string_lossy().to_string());
        }
        let opencode_api_key = secret_store.resolve(
            OPENCODE_API_KEY,
            "OPENCODE_API_KEY",
            config.opencode_api_key.as_deref(),
        );
        let bearer_token = secret_store
            .resolve(
                EDITOR_BEARER_TOKEN,
                "HANDY_EDITOR_BEARER_TOKEN",
                config
                    .editor_bearer_token
                    .as_deref()
                    .or(config.token.as_deref()),
            )
            .unwrap_or_default();
        let origin = config.origin();
        let ticket_path = route::resolve_ticket_path(config.ticket_dir.as_deref());
        let handoff = RouteHandoff::new(ticket_path);

        let persist = config.persist_cache() && !ram_only;
        let base_dir = paths.base_dir.clone();
        let edit_cache = EditCache::new(Some(base_dir.join("edit_cache.json")), persist);
        let originals = OriginalsStore::new(Some(base_dir.join("originals.json")), persist);
        let snapshot = edit_cache.snapshot_entries();
        originals.seed_from_edit_cache(
            snapshot
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str())),
        );

        let context_config = ContextConfig::from_settings(
            config.projects_dir.as_deref(),
            &config.context_roots,
            config.kb_projects_dir.as_deref(),
        );
        let opencode_config = OpenCodeConfig::from_editor_config(&config, opencode_api_key);
        let backend: Arc<dyn LlmBackend> = Arc::new(OpenCodeBackend::new(opencode_config));
        let local_backend: Arc<dyn LlmBackend> =
            local_backend.unwrap_or_else(|| Arc::new(DegradedFallbackBackend::new()));
        let local_loaded = !config.lazy_local_model();
        let session_token = random_hex_32()?;
        let service = Self {
            config: RwLock::new(config),
            paths: paths.clone(),
            session_token,
            bearer_token,
            origin,
            authority: RwLock::new(String::new()),
            secret_store,
            context: ContextService::new(context_config),
            stages: StageStore::default(),
            workspace: WorkspaceTerms::new(),
            recent_turns: RecentTurns::new(),
            originals,
            asr_hints: AsrHints::new(Some(asr_hints_path)),
            handoff,
            edit_cache,
            prompt_cache: PromptCache::new(),
            translate_cache: TranslateCache::new(),
            preview: PreviewCoordinator::new(),
            preroute: PrerouteTracker::new(),
            memory: MemoryExchange::new(),
            backend,
            local_backend,
            hook_pipeline: HookPipeline::new(paths.hooks_dir.clone()),
            model_gate: Arc::new(Semaphore::new(1)),
            local_model_loaded: AtomicBool::new(local_loaded),
            ram_only: AtomicBool::new(ram_only),
            redact_secrets: AtomicBool::new(false),
            bg: Mutex::new(BgState {
                key: None,
                cancel: None,
                done: None,
                cancelled: false,
            }),
            preroute_timer: AtomicU64::new(0),
        };
        Ok(service)
    }

    pub fn load_from_app_data(
        app_data_dir: &Path,
        secret_store: Option<SecretStore>,
    ) -> Result<Self, String> {
        let paths = EditorPaths::from_app_data(app_data_dir);
        let config_path = paths.base_dir.join("local.json");
        let config = if config_path.is_file() {
            EditorConfig::load(&config_path)?
        } else {
            EditorConfig::default()
        };
        let store = secret_store.unwrap_or_else(SecretStore::system_default);
        Self::try_new_with_local_backend(config, paths, store, None, false)
    }

    pub fn load_from_app_data_with_policy(
        app_data_dir: &Path,
        secret_store: Option<SecretStore>,
        ram_only: bool,
        redact_secrets: bool,
    ) -> Result<Self, String> {
        let paths = EditorPaths::from_app_data(app_data_dir);
        let config_path = paths.base_dir.join("local.json");
        let config = if config_path.is_file() {
            EditorConfig::load(&config_path)?
        } else {
            EditorConfig::default()
        };
        let store = secret_store.unwrap_or_else(SecretStore::system_default);
        let service = Self::try_new_with_local_backend(config, paths, store, None, ram_only)?;
        service.apply_host_policy(ram_only, redact_secrets);
        Ok(service)
    }

    pub fn config(&self) -> EditorConfig {
        self.config
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn update_config(&self, config: EditorConfig) {
        let opencode_api_key = self.secret_store.resolve(
            OPENCODE_API_KEY,
            "OPENCODE_API_KEY",
            config.opencode_api_key.as_deref(),
        );
        let opencode_config = OpenCodeConfig::from_editor_config(&config, opencode_api_key);
        if let Ok(mut guard) = self.config.write() {
            *guard = config;
        }
        self.backend.update_config(opencode_config);
    }

    pub fn secret_store(&self) -> &SecretStore {
        &self.secret_store
    }

    /// Apply Handy privacy settings that the editor must honor at runtime.
    pub fn apply_host_policy(&self, ram_only: bool, redact_secrets: bool) {
        self.ram_only.store(ram_only, Ordering::SeqCst);
        self.redact_secrets.store(redact_secrets, Ordering::SeqCst);
        let persist = self.config().persist_cache() && !ram_only;
        self.edit_cache.set_persist(persist);
        self.originals.set_persist(persist);
    }

    fn redact_for_remote(&self, text: &str) -> String {
        if !self.redact_secrets.load(Ordering::SeqCst) {
            return text.to_string();
        }
        let ([redacted], _) = crate::audio_toolkit::text::redact_secret_fields([text]);
        redacted
    }

    pub fn set_bound_port(&self, port: u16) {
        if let Ok(mut authority) = self.authority.write() {
            *authority = format!("127.0.0.1:{port}");
        }
    }

    pub fn authority(&self) -> String {
        let current = self
            .authority
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        if !current.is_empty() {
            return current;
        }
        format!("127.0.0.1:{}", self.config().port)
    }

    pub fn expected_host(&self) -> String {
        self.authority()
    }

    pub fn ticket_enabled(&self) -> bool {
        self.handoff.ticket_path().is_some()
    }

    pub fn session_path(&self) -> Option<PathBuf> {
        self.handoff.session_path()
    }

    pub fn ensure_session_file(&self, force: bool) {
        let Some(path) = self.session_path() else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        if !parent.exists() {
            return;
        }
        if !force && path.exists() {
            return;
        }
        let Ok(mut file) = tempfile::NamedTempFile::new_in(parent) else {
            return;
        };
        let payload = json!({ "token": self.session_token });
        if serde_json::to_writer(&mut file, &payload).is_err() {
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = file
                .as_file()
                .set_permissions(fs::Permissions::from_mode(0o600));
        }
        let _ = file.persist(path);
    }

    pub fn clear_session_file(&self) {
        if let Some(path) = self.session_path() {
            let _ = fs::remove_file(path);
        }
    }

    pub fn local_model_loaded(&self) -> bool {
        self.local_model_loaded.load(Ordering::SeqCst)
    }

    pub fn set_local_model_loaded(&self, loaded: bool) {
        self.local_model_loaded.store(loaded, Ordering::SeqCst);
    }

    pub fn active_model(&self) -> Option<String> {
        if self.local_model_loaded() {
            Some(self.config().model)
        } else {
            None
        }
    }

    pub fn model_gate(&self) -> Arc<Semaphore> {
        self.model_gate.clone()
    }

    pub async fn acquire_model_permit(&self) -> OwnedSemaphorePermit {
        self.model_gate
            .clone()
            .acquire_owned()
            .await
            .expect("model semaphore is never closed")
    }

    pub fn try_acquire_model_permit(&self) -> Option<OwnedSemaphorePermit> {
        self.model_gate.clone().try_acquire_owned().ok()
    }

    pub fn context_terms(&self, cwd: &str) -> Option<Vec<String>> {
        let terms = self.context.context(cwd)?;
        self.workspace.set(&terms);
        Some(terms)
    }

    pub async fn context_terms_async(&self, cwd: &str) -> Option<Vec<String>> {
        let terms = self.context.context_async(cwd).await?;
        self.workspace.set(&terms);
        Some(terms)
    }

    pub fn original_for(&self, text: &str) -> String {
        let text = text.trim();
        if text.is_empty() {
            return String::new();
        }
        self.originals.get(text)
    }

    pub fn original_meta(&self, text: &str) -> Value {
        let text = text.trim();
        let original = if text.is_empty() {
            String::new()
        } else {
            self.originals.get(text)
        };
        let hints = if original.is_empty() {
            Vec::new()
        } else {
            self.asr_hints.matches(&original, text)
        };
        let mut meta = Map::new();
        meta.insert("original".into(), Value::String(original));
        meta.insert(
            "hints".into(),
            serde_json::to_value(hints).unwrap_or_else(|_| Value::Array(Vec::new())),
        );
        let timings = self.stages.timings_for(text);
        if !timings.is_empty() {
            meta.insert(
                "timings".into(),
                serde_json::to_value(timings).unwrap_or(Value::Null),
            );
        }
        Value::Object(meta)
    }

    pub fn record_stages(&self, text: &str, stages: &[(&str, f64)]) {
        self.stages.record(text, stages);
    }

    pub fn stage_timings_for(&self, text: &str) -> HashMap<String, f64> {
        self.stages.timings_for(text)
    }

    pub fn apply_personal(&self, text: &str) -> (String, Vec<(String, String)>) {
        match read_personal_state(&self.paths.hooks_dir) {
            Ok(state) => {
                let ctx = profile_text(&self.paths.hooks_dir, text);
                apply_personal_rules(text, &state, Some(&ctx))
            }
            Err(_) => (text.to_string(), Vec::new()),
        }
    }

    pub fn resolve_post_process_mode(&self) -> String {
        let config = self.config();
        let mut default_mode = config
            .post_process_mode
            .clone()
            .unwrap_or_else(|| "clear".to_string());
        if prompts::is_draft_mode(&default_mode)
            || default_mode == "en_prompt_live"
            || !prompts::is_prompt_mode(&default_mode)
        {
            default_mode = "clear".to_string();
        }
        if !config.post_process_app_modes.is_empty() {
            if let Some(bundle) = frontmost_bundle_id() {
                let bundle = bundle.to_lowercase();
                if !bundle.is_empty() {
                    for (key, value) in &config.post_process_app_modes {
                        if key.to_lowercase() == bundle
                            && !prompts::is_draft_mode(value)
                            && value != "en_prompt_live"
                            && prompts::is_prompt_mode(value)
                        {
                            return value.clone();
                        }
                    }
                }
            }
        }
        default_mode
    }

    pub fn should_preroute(&self) -> bool {
        if self.handoff.ticket_path().is_none() && !self.config().preroute_without_ticket() {
            return false;
        }
        let config = self.config();
        if !config.preroute_only_t3() {
            return true;
        }
        let target = config
            .t3_bundle_id
            .clone()
            .unwrap_or_else(|| "com.t3tools.t3code".to_string())
            .to_lowercase();
        frontmost_bundle_id()
            .map(|bundle| bundle.to_lowercase() == target)
            .unwrap_or(false)
    }

    fn build_en_prompt_input(&self, text: &str, ctx: Option<&str>) -> String {
        let mut lines = Vec::new();
        if let Some(ctx) = ctx.filter(|ctx| !ctx.is_empty()) {
            lines.push(format!("[Window context: {ctx}]"));
        }
        let terms = self.workspace.get();
        if !terms.is_empty() {
            lines.push(format!(
                "[Workspace terms: {}]",
                terms
                    .iter()
                    .take(36)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let recent = self.recent_turns.context();
        if !recent.is_empty() {
            lines.push(format!("[Recent dictations: {recent}]"));
        }
        if lines.is_empty() {
            return text.to_string();
        }
        format!("{}\n{text}", lines.join("\n"))
    }

    fn notify_original_async(&self, text: &str) {
        if !self.config().notify_original_on_translate() {
            return;
        }
        let snippet: String = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(180)
            .collect();
        if snippet.is_empty() {
            return;
        }
        #[cfg(target_os = "macos")]
        {
            std::thread::spawn(move || {
                let _ = std::process::Command::new("osascript")
                    .args([
                        "-e",
                        "on run argv",
                        "-e",
                        "display notification (item 1 of argv) with title \"Handy (RU -> EN)\"",
                        "-e",
                        "end run",
                        &snippet,
                    ])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            });
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = snippet;
        }
    }

    fn already_clean(text: &str) -> bool {
        static NEEDS_EDIT_FILLER: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r"(?i)\b(?:ну|типа|короче|как бы|э+м*|ммм+|хм+)\b")
                .expect("needs edit filler")
        });
        static REPEAT: Lazy<Regex> = Lazy::new(|| {
            Regex::new(r"(?i)\b([а-яёa-z]{2,})\s*,?\s+([а-яёa-z]{2,})\b")
                .expect("needs edit repeat")
        });
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let needs_edit = NEEDS_EDIT_FILLER.is_match(trimmed)
            || REPEAT.captures_iter(trimmed).any(|captures| {
                captures
                    .get(1)
                    .zip(captures.get(2))
                    .is_some_and(|(left, right)| {
                        left.as_str().to_lowercase() == right.as_str().to_lowercase()
                    })
            });
        if needs_edit {
            return false;
        }
        let first = trimmed.chars().next().unwrap_or('\0');
        if first.is_lowercase() {
            return false;
        }
        let words = trimmed.split_whitespace().count();
        words <= 3
            && trimmed
                .chars()
                .last()
                .is_some_and(|ch| matches!(ch, '.' | '!' | '?'))
    }

    async fn rewrite(
        &self,
        mut s: String,
        pp_mode: &str,
        ctx: Option<String>,
        _hits: Vec<(String, String)>,
        timings: &mut HashMap<String, f64>,
    ) -> String {
        let config = self.config();
        let mut cmd_prefix = String::new();
        if pp_mode == "en_prompt" && config.direct_slash_commands() {
            let (route, rest) = route::detect_direct_pstack(&s);
            if !route.is_empty() {
                cmd_prefix = format!("/{route}");
                s = rest;
                if s.trim().is_empty() {
                    return cmd_prefix;
                }
            }
        }
        static EN_FILLER: Lazy<Regex> =
            Lazy::new(|| Regex::new(r"(?i)\b(?:uh+m*|um+|hmm+)\b").expect("en filler regex"));
        if pp_mode == "en_prompt"
            && !has_cyrillic(&s)
            && !EN_FILLER.is_match(&s)
            && s.split_whitespace().count() <= 12
        {
            let res = s.trim().to_string();
            return if cmd_prefix.is_empty() {
                res
            } else {
                format!("{cmd_prefix} {res}")
            };
        }
        let started = Instant::now();
        let use_cache = !(pp_mode == "en_prompt" && s.split_whitespace().count() <= 2);
        if use_cache {
            if let Some(cached) = self.edit_cache.get(pp_mode, &s) {
                let final_out = if !cmd_prefix.is_empty() && !cached.starts_with(&cmd_prefix) {
                    format!("{cmd_prefix} {cached}")
                } else {
                    cached
                };
                if pp_mode == "en_prompt" {
                    timings.insert("translationMs".into(), elapsed_ms(started));
                    self.originals.put(&final_out, &s);
                    self.recent_turns.record(&s, &final_out);
                    self.notify_original_async(&s);
                }
                return final_out;
            }
        }
        if config.post_process_backend() == "opencode" && self.backend.is_enabled(pp_mode) {
            let ocp_input = if pp_mode == "en_prompt" {
                self.build_en_prompt_input(&s, ctx.as_deref())
            } else if let Some(ctx) = ctx.as_deref().filter(|ctx| !ctx.is_empty()) {
                format!("[Context: {ctx}]\n{s}")
            } else {
                s.clone()
            };
            match self.backend.rewrite(&ocp_input, pp_mode, None).await {
                Ok(out) if !out.is_empty() => {
                    let final_out = if !cmd_prefix.is_empty() && !out.starts_with(&cmd_prefix) {
                        format!("{cmd_prefix} {out}")
                    } else {
                        out.clone()
                    };
                    if use_cache && self.backend.last_finish_reason().as_deref() != Some("length") {
                        self.edit_cache.put(pp_mode, &s, &out);
                    }
                    if pp_mode == "en_prompt" {
                        timings.insert("translationMs".into(), elapsed_ms(started));
                        self.originals.put(&final_out, &s);
                        self.recent_turns.record(&s, &final_out);
                        self.notify_original_async(&s);
                    }
                    return final_out;
                }
                Ok(_) | Err(_) => {}
            }
        }
        if Self::already_clean(&s) {
            return if cmd_prefix.is_empty() {
                s
            } else {
                format!("{cmd_prefix} {s}")
            };
        }
        let _permit = self.acquire_model_permit().await;
        let raw = match self.local_backend.rewrite(&s, pp_mode, None).await {
            Ok(raw) if !raw.is_empty() => raw,
            _ => s.clone(),
        };
        let res = if raw == s {
            s
        } else {
            glossary::checked(&s, &raw)
        };
        if cmd_prefix.is_empty() {
            res
        } else {
            format!("{cmd_prefix} {res}")
        }
    }

    pub async fn edit(
        &self,
        raw: &str,
        pp_mode: &str,
        timings: &mut HashMap<String, f64>,
    ) -> String {
        let (ctx, s) = split_handy_context(raw);
        if s.trim().is_empty() || s.chars().count() > 1800 || s.contains("<|") || s.contains("```")
        {
            return s;
        }
        let started = Instant::now();
        let (s, hits) = self.apply_personal(&s);
        timings.insert("correctionMs".into(), elapsed_ms(started));
        self.cancel_bg_prompt(None);
        let started = Instant::now();
        let result = self.rewrite(s, pp_mode, ctx, hits, timings).await;
        if !timings.contains_key("translationMs") {
            let extra = elapsed_ms(started);
            *timings.entry("correctionMs".into()).or_insert(0.0) += extra;
        }
        result
    }

    pub async fn handle_live_preview(
        &self,
        raw_text: &str,
        raw_ctx: Option<&str>,
    ) -> PreviewOutcome {
        let config = self.config();
        if self.resolve_post_process_mode() != "en_prompt"
            && !config.live_preview_translate_enabled()
        {
            return PreviewOutcome::Empty204;
        }
        let text = self.apply_personal(raw_text).0.trim().to_string();
        if text.is_empty() {
            return PreviewOutcome::Empty204;
        }
        if !has_cyrillic(&text) {
            self.preview.cancel_live_preview();
            return PreviewOutcome::Json(json!({
                "translation": text,
                "backend": "passthrough",
            }));
        }
        let context_words: Vec<&str> = raw_ctx.unwrap_or("").split_whitespace().collect();
        let start = context_words.len().saturating_sub(15);
        let context_en = context_words[start..].join(" ");
        let context_opt = if context_en.is_empty() {
            None
        } else {
            Some(context_en.as_str())
        };
        let (generation, token) = self.preview.start_live_preview();
        let outcome = async {
            if config.post_process_backend() == "opencode" && self.backend.is_enabled("en_prompt") {
                let out = self
                    .backend
                    .translate_preview(&text, context_opt, Some(token.clone()))
                    .await;
                if token.is_set() || !self.preview.is_current(generation) {
                    return PreviewOutcome::Empty204;
                }
                if !out.is_empty() {
                    return PreviewOutcome::Json(json!({
                        "translation": out,
                        "backend": "opencode",
                    }));
                }
            }
            if !self.local_model_loaded()
                && config.lazy_local_model()
                && !config.live_preview_allow_cold_load()
            {
                return PreviewOutcome::Empty204;
            }
            let permit = match self.try_acquire_model_permit() {
                Some(permit) => permit,
                None => return PreviewOutcome::Busy409,
            };
            if token.is_set() || !self.preview.is_current(generation) {
                drop(permit);
                return PreviewOutcome::Empty204;
            }
            if !self.local_model_loaded()
                && config.lazy_local_model()
                && !config.live_preview_allow_cold_load()
            {
                drop(permit);
                return PreviewOutcome::Empty204;
            }
            let out = self
                .local_backend
                .translate_preview(&text, context_opt, Some(token.clone()))
                .await;
            drop(permit);
            if token.is_set() || !self.preview.is_current(generation) || out.is_empty() {
                PreviewOutcome::Empty204
            } else {
                PreviewOutcome::Json(json!({
                    "translation": out,
                    "backend": "mlx",
                }))
            }
        }
        .await;
        self.preview.finish_live_preview(generation);
        outcome
    }

    pub fn cancel_preroute(&self) {
        let (_generation, previous) = self.preroute.cancel();
        self.preroute_timer.fetch_add(1, Ordering::SeqCst);
        if let Some((digest, event)) = previous {
            if let Some(digest) = digest {
                self.handoff.finish_preroute(&digest, event.as_ref(), None);
            } else if let Some(event) = event {
                event.set(None);
            }
        }
    }

    pub fn schedule_preroute(self: &Arc<Self>, reg: Option<Registration>, delay: Duration) {
        self.cancel_preroute();
        let Some(reg) = reg else {
            return;
        };
        let begin = self.preroute.begin(&reg.digest, reg.event.clone());
        let generation = begin.generation;
        let token = begin.token;
        let quick = route::quick_detailed(&reg.text, &reg.original);
        if let Some(quick) = quick {
            let started = Instant::now();
            self.stages
                .record(&reg.text, &[("routingMs", elapsed_ms(started))]);
            self.handoff
                .finish_preroute(&reg.digest, Some(&reg.event), Some(quick));
            if delay.is_zero() {
                self.schedule_bg_prompt(&reg.text, "clear");
            } else {
                let service = Arc::clone(self);
                let text = reg.text.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    if service.preroute.is_current(generation) && !token.is_set() {
                        service.schedule_bg_prompt(&text, "clear");
                    }
                });
            }
            return;
        }
        let service = Arc::clone(self);
        tokio::spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            if token.is_set() || !service.preroute.is_current(generation) {
                service
                    .handoff
                    .finish_preroute(&reg.digest, Some(&reg.event), None);
                return;
            }
            let result = 'routing: {
                let started = Instant::now();
                let remote_text = service.redact_for_remote(&reg.text);
                let remote_original = service.redact_for_remote(&reg.original);
                let remote = service
                    .backend
                    .classify_route(&remote_text, &remote_original, false, Some(token.clone()))
                    .await;
                let outcome = match remote {
                    Some(value) => value,
                    None => service
                        .local_backend
                        .classify_route(&reg.text, &reg.original, false, Some(token.clone()))
                        .await
                        .unwrap_or_else(RouteResult::none),
                };
                service
                    .stages
                    .record(&reg.text, &[("routingMs", elapsed_ms(started))]);
                break 'routing outcome;
            };
            if token.is_set() || !service.preroute.is_current(generation) {
                service
                    .handoff
                    .finish_preroute(&reg.digest, Some(&reg.event), None);
                return;
            }
            service
                .handoff
                .finish_preroute(&reg.digest, Some(&reg.event), Some(result));
            service.schedule_bg_prompt(&reg.text, "clear");
        });
    }

    pub fn cancel_bg_prompt(&self, except_key: Option<&(String, String)>) {
        if let Ok(mut bg) = self.bg.lock() {
            if except_key.is_none() || bg.key.as_ref() != except_key {
                if let Some(cancel) = bg.cancel.take() {
                    cancel.cancel();
                    bg.cancelled = true;
                }
            }
        }
    }

    pub fn schedule_bg_prompt(self: &Arc<Self>, text: &str, mode: &str) {
        if !self.config().bg_prompt_enabled() {
            return;
        }
        let text = text.trim().to_string();
        if text.is_empty()
            || text.chars().count() < 12
            || text.chars().count() > 1800
            || text.contains("<|")
            || text.starts_with(['/', '$', '@'])
        {
            return;
        }
        let key = (mode.to_string(), text.clone());
        if self.prompt_cache.get(mode, &text).is_some() {
            return;
        }
        {
            let Ok(mut bg) = self.bg.lock() else {
                return;
            };
            if bg.key.as_ref() == Some(&key)
                && !bg.cancelled
                && bg
                    .done
                    .as_ref()
                    .is_some_and(|done| !done.load(Ordering::SeqCst))
                && bg.cancel.as_ref().is_some_and(|cancel| !cancel.is_set())
            {
                return;
            }
            if let Some(cancel) = bg.cancel.take() {
                cancel.cancel();
            }
            let cancel = CancellationToken::new();
            let done = Arc::new(AtomicBool::new(false));
            bg.key = Some(key.clone());
            bg.cancel = Some(cancel.clone());
            bg.done = Some(done.clone());
            bg.cancelled = false;
            let service = Arc::clone(self);
            let text_worker = text.clone();
            let mode_worker = mode.to_string();
            tokio::spawn(async move {
                let mut res = String::new();
                if !cancel.is_set() {
                    if service.backend.is_enabled(&mode_worker) {
                        res = service
                            .backend
                            .rewrite(&text_worker, &mode_worker, Some(cancel.clone()))
                            .await
                            .unwrap_or_default();
                    }
                    if res.is_empty() && !cancel.is_set() {
                        let _permit = service.acquire_model_permit().await;
                        if !cancel.is_set() {
                            res = service
                                .local_backend
                                .rewrite(&text_worker, &mode_worker, Some(cancel.clone()))
                                .await
                                .unwrap_or_default();
                        }
                    }
                }
                {
                    let bg = service
                        .bg
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    // Hold the background-state lock while checking the token
                    // and publishing the result so a concurrent cancellation
                    // cannot race a cancelled prompt into the cache.
                    if !res.is_empty() && !cancel.is_set() {
                        service.prompt_cache.put(&mode_worker, &text_worker, &res);
                    }
                    done.store(true, Ordering::SeqCst);
                    drop(bg);
                }
            });
        }
    }

    pub fn bg_prompt_state(&self, mode: &str, text: &str) -> (bool, Option<Arc<AtomicBool>>) {
        let key = (mode.to_string(), text.to_string());
        let bg = self
            .bg
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let waiting = bg.key.as_ref() == Some(&key)
            && !bg.cancelled
            && bg
                .done
                .as_ref()
                .is_some_and(|done| !done.load(Ordering::SeqCst))
            && bg.cancel.as_ref().is_some_and(|cancel| !cancel.is_set());
        (waiting, bg.done.clone())
    }

    pub async fn wait_bg_prompt(
        &self,
        mode: &str,
        text: &str,
        timeout: Duration,
    ) -> Option<String> {
        let (waiting, done) = self.bg_prompt_state(mode, text);
        if !waiting {
            return None;
        }
        let mut done = done?;
        let deadline = Instant::now() + timeout;
        loop {
            if done.load(Ordering::SeqCst) {
                return self.prompt_cache.get(mode, text);
            }
            if Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            let (still_waiting, current) = self.bg_prompt_state(mode, text);
            if !still_waiting {
                if let Some(current) = current {
                    if current.load(Ordering::SeqCst) {
                        return self.prompt_cache.get(mode, text);
                    }
                }
                return None;
            }
            done = current?;
        }
    }

    pub async fn draft_prompt(
        &self,
        mode: &str,
        text: &str,
        cancel: CancellationToken,
    ) -> Result<String, PromptResponse> {
        self.preview.begin_final_work();
        self.cancel_bg_prompt(None);
        let mut amended = String::new();
        if self.backend.is_enabled(mode) {
            match self.backend.rewrite(text, mode, Some(cancel.clone())).await {
                Ok(out) if !out.is_empty() => amended = out,
                Ok(_) => {}
                Err(_) => {
                    if cancel.is_set() {
                        return Err(PromptResponse::NotFound);
                    }
                }
            }
        }
        if amended.is_empty() {
            if cancel.is_set() {
                return Err(PromptResponse::NotFound);
            }
            let permit = self.acquire_model_permit().await;
            let result = self
                .local_backend
                .rewrite(text, mode, Some(cancel.clone()))
                .await;
            drop(permit);
            amended = result.map_err(|_| PromptResponse::NotFound)?;
        }
        if amended.is_empty()
            || amended.starts_with('/')
            || amended.starts_with('$')
            || amended.starts_with('@')
            || amended.starts_with("<|")
        {
            return Err(PromptResponse::NotFound);
        }
        if mode == "revise" {
            if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(amended.trim()) {
                if object.contains_key("draft") && object.contains_key("correction") {
                    return Err(PromptResponse::NotFound);
                }
            }
        }
        Ok(amended)
    }

    pub async fn prompt_stream(
        &self,
        mode: &str,
        text: &str,
        cancel: CancellationToken,
        on_delta: &mut (dyn FnMut(&str) -> bool + Send),
    ) -> opencode::StreamOutcome {
        self.preview.begin_final_work();
        self.cancel_preroute();
        self.cancel_bg_prompt(None);
        if self.backend.is_enabled(mode) {
            let mut emitted = false;
            let outcome = {
                let mut tracked = |delta: &str| {
                    if !delta.is_empty() {
                        emitted = true;
                    }
                    on_delta(delta)
                };
                self.backend
                    .rewrite_stream(text, mode, Some(cancel.clone()), &mut tracked)
                    .await
            };
            if outcome.completed || outcome.cancelled {
                return outcome;
            }
            if emitted {
                // OpenCode already streamed partial text to the client; never
                // append a second local backend answer or cache the fragment.
                return opencode::StreamOutcome {
                    completed: false,
                    cancelled: cancel.is_set(),
                };
            }
        }
        if cancel.is_set() {
            return opencode::StreamOutcome {
                completed: false,
                cancelled: true,
            };
        }
        if self.local_backend.is_enabled(mode) {
            let _permit = self.acquire_model_permit().await;
            return self
                .local_backend
                .rewrite_stream(text, mode, Some(cancel), on_delta)
                .await;
        }
        opencode::StreamOutcome::default()
    }

    pub async fn handle_chat_completion(
        self: &Arc<Self>,
        received: Instant,
        model: &str,
        content: &str,
    ) -> Result<Value, ()> {
        self.preview.begin_final_work();
        self.cancel_preroute();
        self.cancel_bg_prompt(None);
        let mut timings = HashMap::new();
        timings.insert("handoffMs".into(), elapsed_ms(received));
        let pp_mode = self.resolve_post_process_mode();
        let (_ctx_unused, raw_for_route) = split_handy_context(content);
        let out = self.edit(content, &pp_mode, &mut timings).await;
        let started = Instant::now();
        let reg = if out.trim().is_empty() {
            None
        } else {
            self.handoff.register(&out, Some(&raw_for_route))
        };
        *timings.entry("handoffMs".into()).or_insert(0.0) += elapsed_ms(started);
        let pairs: Vec<(&str, f64)> = timings
            .iter()
            .map(|(key, value)| (key.as_str(), *value))
            .collect();
        self.stages.record(&out, &pairs);
        let response = json!({
            "id": "local",
            "object": "chat.completion",
            "created": unix_seconds(),
            "model": model,
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": out},
                "finish_reason": "stop"
            }],
        });
        if self.config().post_process_backend() == "opencode" && !out.trim().is_empty() {
            self.prompt_cache.put(&pp_mode, out.trim(), out.trim());
        }
        if self.should_preroute() {
            self.schedule_preroute(reg, Duration::ZERO);
        }
        Ok(response)
    }

    pub async fn handle_voice_register(self: &Arc<Self>, raw_text: &str, received: Instant) {
        if raw_text.is_empty() {
            return;
        }
        let reg = self.handoff.register(raw_text, None);
        self.stages
            .record(raw_text, &[("handoffMs", elapsed_ms(received))]);
        if self.should_preroute() {
            self.schedule_preroute(reg, Duration::from_millis(150));
        }
    }

    pub fn translate_cache_get(&self, text: &str) -> Option<String> {
        self.translate_cache.get(text)
    }

    pub fn translate_cache_put(&self, text: &str, value: &str) {
        self.translate_cache.put(text, value);
    }

    pub fn prompt_cache_get(&self, mode: &str, text: &str) -> Option<String> {
        self.prompt_cache.get(mode, text)
    }

    pub fn prompt_cache_put(&self, mode: &str, text: &str, value: &str) {
        self.prompt_cache.put(mode, text, value);
    }

    pub fn status(&self) -> Value {
        let config = self.config();
        json!({
            "active": self.active_model(),
            "prompt_backend": config.prompt_backend(),
            "post_process_backend": config.post_process_backend(),
            "opencode_model": config.opencode_model.clone().unwrap_or_else(|| opencode::DEFAULT_MODEL.to_string()),
            "mlx_bytes": 0,
            "cache_bytes": 0,
            "ticket_enabled": self.ticket_enabled(),
        })
    }

    pub fn models(&self) -> Vec<String> {
        let configured = self.config().model;
        let mut models = Vec::new();
        for model in [
            configured,
            "Qwen3-4B-Instruct-2507-4bit".to_string(),
            "Qwen2.5-1.5B-Instruct-4bit".to_string(),
        ] {
            if !model.is_empty() && !models.contains(&model) {
                models.push(model);
            }
        }
        models
    }

    pub fn backend_error_reason(&self) -> String {
        self.backend
            .last_http_error()
            .unwrap_or_else(|| "upstream_unavailable".to_string())
    }
}

fn random_hex_32() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| format!("OS randomness unavailable: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}
