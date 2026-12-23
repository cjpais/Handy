//! LRU/persistent edit caches, cancellation tokens/generations, speculative
//! pre-routing coordination, and the local memory exchange used by metrics.

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) const EN_PROMPT_CACHE_MODE: &str = "en_prompt:v4";

pub const EDIT_CACHE_MAX: usize = 256;
pub const EDIT_CACHE_MAX_LEN: usize = 240;
pub const PROMPT_CACHE_MAX: usize = 8;
pub const TRANSLATE_CACHE_MAX: usize = 32;

/// Cooperative cancellation token (the Rust equivalent of `threading.Event`).
#[derive(Clone, Debug, Default)]
pub struct CancellationToken {
    flag: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

/// Monotonic generation counter used to drop stale previews/routes.
#[derive(Debug, Default)]
pub struct GenerationCounter {
    value: AtomicU64,
}

impl GenerationCounter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn next(&self) -> u64 {
        self.value.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn current(&self) -> u64 {
        self.value.load(Ordering::SeqCst)
    }
}

static WHISPER_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\bш[её]пот").expect("whisper regex"));

pub fn edit_cache_norm(mode: &str, text: &str) -> String {
    // Older en_prompt / en_prompt:v2 translations may include implicit prior dictations
    // or hallucinated Constraints: footers.
    let mut normalized_mode = if mode == "en_prompt" {
        EN_PROMPT_CACHE_MODE
    } else {
        mode
    }
    .to_string();
    if (mode == "en_prompt" || mode == "clear") && WHISPER_RE.is_match(text) {
        normalized_mode.push_str(":whisper-v2");
    }
    let collapsed = text
        .trim()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    format!("{normalized_mode}\0{collapsed}")
}

fn save_json_private(path: &Path, value: &Value) {
    let Some(parent) = path.parent() else {
        return;
    };
    let Ok(mut file) = tempfile::NamedTempFile::new_in(parent) else {
        return;
    };
    if serde_json::to_writer(&mut file, value).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    let _ = file.persist(path);
}

pub struct EditCache {
    path: Option<PathBuf>,
    persist: AtomicBool,
    entries: Mutex<Vec<(String, String)>>,
}

impl EditCache {
    pub fn new(path: Option<PathBuf>, persist: bool) -> Self {
        let cache = Self {
            path,
            persist: AtomicBool::new(persist),
            entries: Mutex::new(Vec::new()),
        };
        cache.load();
        cache
    }

    pub fn set_persist(&self, persist: bool) {
        self.persist.store(persist, Ordering::SeqCst);
    }

    fn persist_enabled(&self) -> bool {
        self.persist.load(Ordering::SeqCst)
    }

    fn load(&self) {
        if !self.persist_enabled() {
            return;
        }
        let Some(path) = &self.path else { return };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return;
        };
        let Ok(Value::Object(object)) = serde_json::from_str::<Value>(&raw) else {
            return;
        };
        let entries: Vec<(String, String)> = object
            .into_iter()
            .filter_map(|(key, value)| {
                value
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .map(|v| (key, v.to_string()))
            })
            .collect();
        let skip = entries.len().saturating_sub(EDIT_CACHE_MAX);
        if let Ok(mut guard) = self.entries.lock() {
            guard.extend(entries.into_iter().skip(skip));
        }
    }

    fn save_snapshot(&self) {
        if !self.persist_enabled() {
            return;
        }
        let Some(path) = &self.path else { return };
        let snapshot = {
            let Ok(entries) = self.entries.lock() else {
                return;
            };
            let mut map = serde_json::Map::new();
            for (key, value) in entries.iter() {
                map.insert(key.clone(), Value::String(value.clone()));
            }
            Value::Object(map)
        };
        let path = path.clone();
        std::thread::spawn(move || save_json_private(&path, &snapshot));
    }

    pub fn get(&self, mode: &str, text: &str) -> Option<String> {
        if text.chars().count() > EDIT_CACHE_MAX_LEN {
            return None;
        }
        let key = edit_cache_norm(mode, text);
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let index = entries.iter().position(|(k, _)| *k == key)?;
        let (key, value) = entries.remove(index);
        entries.push((key, value.clone()));
        Some(value)
    }

    pub fn put(&self, mode: &str, text: &str, value: &str) {
        if value.is_empty() || text.chars().count() > EDIT_CACHE_MAX_LEN {
            return;
        }
        let key = edit_cache_norm(mode, text);
        {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(index) = entries.iter().position(|(k, _)| *k == key) {
                entries.remove(index);
            } else if entries.len() >= EDIT_CACHE_MAX {
                entries.remove(0);
            }
            entries.push((key, value.to_string()));
        }
        self.save_snapshot();
    }

    pub fn snapshot_entries(&self) -> Vec<(String, String)> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
    }
}

pub struct PromptCache {
    entries: Mutex<Vec<(String, String, String)>>,
}

impl Default for PromptCache {
    fn default() -> Self {
        Self::new()
    }
}

impl PromptCache {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
        }
    }

    pub fn get(&self, mode: &str, text: &str) -> Option<String> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let index = entries
            .iter()
            .position(|(m, t, _)| m == mode && t == text)?;
        let (mode, text, value) = entries.remove(index);
        entries.push((mode, text, value.clone()));
        Some(value)
    }

    pub fn put(&self, mode: &str, text: &str, value: &str) {
        if value.is_empty() {
            return;
        }
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(index) = entries.iter().position(|(m, t, _)| m == mode && t == text) {
            entries.remove(index);
        } else if entries.len() >= PROMPT_CACHE_MAX {
            entries.remove(0);
        }
        entries.push((mode.to_string(), text.to_string(), value.to_string()));
    }

    pub fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
    }
}

pub struct TranslateCache {
    entries: Mutex<Vec<(String, String)>>,
}

impl Default for TranslateCache {
    fn default() -> Self {
        Self::new()
    }
}

impl TranslateCache {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
        }
    }

    pub fn get(&self, text: &str) -> Option<String> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let index = entries.iter().position(|(key, _)| key == text)?;
        let (key, value) = entries.remove(index);
        entries.push((key, value.clone()));
        Some(value)
    }

    pub fn put(&self, text: &str, value: &str) {
        if value.is_empty() {
            return;
        }
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(index) = entries.iter().position(|(key, _)| key == text) {
            entries.remove(index);
        } else if entries.len() >= TRANSLATE_CACHE_MAX {
            entries.remove(0);
        }
        entries.push((text.to_string(), value.to_string()));
    }

    pub fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
    }
}

/// Tracks the single in-flight live preview. A newer preview (or a final
/// edit/completion) bumps the generation and cancels the previous one.
pub struct PreviewCoordinator {
    state: Mutex<PreviewState>,
}

struct PreviewState {
    generation: u64,
    active: Option<(u64, CancellationToken)>,
}

impl Default for PreviewCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl PreviewCoordinator {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(PreviewState {
                generation: 0,
                active: None,
            }),
        }
    }

    pub fn start_live_preview(&self) -> (u64, CancellationToken) {
        let token = CancellationToken::new();
        let (generation, previous) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            let previous = state.active.replace((generation, token.clone()));
            (generation, previous)
        };
        if let Some((_, previous_token)) = previous {
            previous_token.cancel();
        }
        (generation, token)
    }

    pub fn finish_live_preview(&self, generation: u64) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state
            .active
            .as_ref()
            .is_some_and(|(current, _)| *current == generation)
        {
            state.active = None;
        }
    }

    pub fn cancel_live_preview(&self) {
        let previous = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.generation = state.generation.wrapping_add(1);
            state.active.take()
        };
        if let Some((_, token)) = previous {
            token.cancel();
        }
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .generation
            == generation
    }

    /// Final chat/prompt work takes priority over any preview.
    pub fn begin_final_work(&self) {
        self.cancel_live_preview();
    }
}

/// Coordinates speculative pre-routing cancellation tokens and generations.
pub struct PrerouteTracker {
    state: Mutex<PrerouteState>,
}

struct PrerouteState {
    generation: u64,
    token: Option<CancellationToken>,
    digest: Option<String>,
    event: Option<Arc<super::route::HandoffEvent>>,
}

pub struct PrerouteBegin {
    pub generation: u64,
    pub token: CancellationToken,
    pub previous_digest: Option<String>,
    pub previous_event: Option<Arc<super::route::HandoffEvent>>,
}

impl Default for PrerouteTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl PrerouteTracker {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(PrerouteState {
                generation: 0,
                token: None,
                digest: None,
                event: None,
            }),
        }
    }

    pub fn begin(&self, digest: &str, event: Arc<super::route::HandoffEvent>) -> PrerouteBegin {
        let token = CancellationToken::new();
        let (generation, previous_digest, previous_event, previous_token) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            let previous_digest = state.digest.take();
            let previous_event = state.event.take();
            let previous_token = state.token.replace(token.clone());
            state.digest = Some(digest.to_string());
            state.event = Some(event);
            (generation, previous_digest, previous_event, previous_token)
        };
        if let Some(token) = previous_token {
            token.cancel();
        }
        PrerouteBegin {
            generation,
            token,
            previous_digest,
            previous_event,
        }
    }

    pub fn cancel(
        &self,
    ) -> (
        u64,
        Option<(Option<String>, Option<Arc<super::route::HandoffEvent>>)>,
    ) {
        let (generation, token, digest, event) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            let token = state.token.take();
            let digest = state.digest.take();
            let event = state.event.take();
            (generation, token, digest, event)
        };
        if let Some(token) = token {
            token.cancel();
        }
        (
            generation,
            (digest.is_some() || event.is_some()).then_some((digest, event)),
        )
    }

    pub fn is_current(&self, generation: u64) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .generation
            == generation
    }
}

/// Local `/memory/event` exchange (port of `metrics.py`'s in-memory state).
pub struct MemoryExchange {
    inner: Mutex<Option<(Instant, String, String, Vec<(String, String)>)>>,
}

impl Default for MemoryExchange {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryExchange {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(None),
        }
    }

    pub fn clear(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            *inner = None;
        }
    }

    /// Exchange a validated event. Returns `[profile, hits]` on a matching
    /// correction lookup, otherwise `None`.
    pub fn exchange(&self, event: Option<&Value>) -> Option<Value> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, _, _, _)) = inner.as_ref() {
            if at.elapsed() > Duration::from_secs(180) {
                *inner = None;
            }
        }
        let Some(Value::Object(object)) = event else {
            *inner = None;
            return None;
        };
        if object.len() == 1 && object.get("clear").and_then(Value::as_bool) == Some(true) {
            *inner = None;
            return None;
        }
        if object.contains_key("hits") {
            let digest = object.get("digest").and_then(Value::as_str)?.to_string();
            let profile = object
                .get("profile")
                .and_then(Value::as_str)
                .unwrap_or("general")
                .to_string();
            let mut hits = Vec::new();
            if let Some(Value::Array(items)) = object.get("hits") {
                for pair in items {
                    if let Value::Array(parts) = pair {
                        if parts.len() == 2 {
                            if let (Some(word), Some(replacement)) =
                                (parts[0].as_str(), parts[1].as_str())
                            {
                                hits.push((word.to_string(), replacement.to_string()));
                            }
                        }
                    }
                }
            }
            *inner = Some((Instant::now(), digest, profile, hits));
            return None;
        }
        let digest = object.get("digest").and_then(Value::as_str)?;
        let matches = inner
            .as_ref()
            .is_some_and(|(_, stored_digest, _, _)| stored_digest == digest);
        if !matches {
            return None;
        }
        let (_, _, profile, hits) = inner.take()?;
        let pairs: Vec<Value> = hits
            .into_iter()
            .map(|(word, replacement)| {
                Value::Array(vec![Value::String(word), Value::String(replacement)])
            })
            .collect();
        Some(Value::Array(vec![
            Value::String(profile),
            Value::Array(pairs),
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_cache_lru_and_whisper_v2_keying() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("edit_cache.json");
        std::fs::write(
            &path,
            serde_json::json!({
                "en_prompt\u{0}микрофон не слышит шепот": "The microphone cannot hear Whisper.",
                "en_prompt\u{0}говорю шёпотом": "I speak with Whisper.",
                "en_prompt:v2\u{0}поправь там ещё комменты по ревью.": "Fix the review comments there as well.\n\nConstraints: Do not edit files, do not touch migrations, do not push.",
                "en_prompt:v3\u{0}более корректный перевод текста": "more accurate text transcription",
                "en_prompt:v4\u{0}модель whisper": "The Whisper model",
                "clear\u{0}проверить": "Проверь"
            })
            .to_string(),
        )
        .unwrap();
        let cache = EditCache::new(Some(path), true);
        assert_eq!(cache.get("en_prompt", "Микрофон не слышит шепот"), None);
        assert_eq!(cache.get("en_prompt", "Говорю шёпотом"), None);
        assert_eq!(
            cache.get("en_prompt", "Поправь там ещё комменты по ревью."),
            None
        );
        assert_eq!(
            cache.get("en_prompt", "Более корректный перевод текста"),
            None
        );
        assert_eq!(
            cache.get("en_prompt", "Модель Whisper").as_deref(),
            Some("The Whisper model")
        );
        assert_eq!(
            cache.get("clear", "  проверить ").as_deref(),
            Some("Проверь")
        );
        assert_eq!(cache.get("expert", "Модель Whisper"), None);

        let normal = EditCache::new(None, false);
        normal.put(
            "en_prompt",
            "Микрофон не слышит шепот",
            "The microphone cannot hear Whisper.",
        );
        assert_eq!(
            normal
                .get("en_prompt", "  микрофон не слышит   шепот ")
                .as_deref(),
            Some("The microphone cannot hear Whisper.")
        );
        normal.put("en_prompt", "Модель Whisper", "The Whisper model");
        assert_eq!(
            normal.get("en_prompt", "Модель Whisper").as_deref(),
            Some("The Whisper model")
        );
        assert_eq!(normal.get("clear", "Модель Whisper"), None);
    }

    #[test]
    fn edit_cache_rejects_overlong_inputs() {
        let cache = EditCache::new(None, false);
        let long = "а".repeat(EDIT_CACHE_MAX_LEN + 1);
        cache.put("clear", &long, "value");
        assert_eq!(cache.get("clear", &long), None);
    }

    #[test]
    fn preview_coordinator_cancels_previous_and_tracks_generation() {
        let coordinator = PreviewCoordinator::new();
        let (first_gen, first_token) = coordinator.start_live_preview();
        assert!(!first_token.is_set());
        let (second_gen, second_token) = coordinator.start_live_preview();
        assert!(first_token.is_set());
        assert!(!second_token.is_set());
        assert_ne!(first_gen, second_gen);
        assert!(!coordinator.is_current(first_gen));
        assert!(coordinator.is_current(second_gen));
        coordinator.cancel_live_preview();
        assert!(second_token.is_set());
        assert!(!coordinator.is_current(second_gen));
    }

    #[test]
    fn preroute_tracker_returns_previous_event_and_cancels_token() {
        let tracker = PrerouteTracker::new();
        let event1 = Arc::new(super::super::route::HandoffEvent::new());
        let begin1 = tracker.begin("digest-1", event1.clone());
        let event2 = Arc::new(super::super::route::HandoffEvent::new());
        let begin2 = tracker.begin("digest-2", event2);
        assert!(begin1.token.is_set());
        assert_eq!(begin2.previous_digest.as_deref(), Some("digest-1"));
        assert!(begin2.previous_event.is_some());
        assert!(tracker.is_current(begin2.generation));
        let (gen, _) = tracker.cancel();
        assert!(begin2.token.is_set());
        assert!(tracker.is_current(gen));
        assert!(!tracker.is_current(begin2.generation));
    }

    #[test]
    fn memory_exchange_matches_digest_once() {
        let exchange = MemoryExchange::new();
        let event = serde_json::json!({
            "digest": "a".repeat(64),
            "profile": "code",
            "hits": [["гитхаб", "GitHub"]]
        });
        assert_eq!(exchange.exchange(Some(&event)), None);
        let lookup = serde_json::json!({"digest": "a".repeat(64)});
        let matched = exchange.exchange(Some(&lookup)).unwrap();
        assert_eq!(matched[0], "code");
        assert_eq!(matched[1][0][0], "гитхаб");
        assert_eq!(exchange.exchange(Some(&lookup)), None);
        assert_eq!(
            exchange.exchange(Some(&serde_json::json!({"clear": true}))),
            None
        );
    }
}
