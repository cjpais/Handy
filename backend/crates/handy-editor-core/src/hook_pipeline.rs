//! Port of the active `hooks/transcription` pipeline: protected code/paths,
//! dictated-pause cleanup, code-context glossary, personal rules, metrics
//! recording, personal notify datagram, and the optional `/voice/register`
//! callback.

use super::cache::edit_cache_norm;
use super::context::elapsed_ms;
use super::glossary::{
    clean_dictated_pauses, fix_punctuation_spacing, matches_secret, replace_spoken_mcp,
    secret_regex, Glossary,
};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

static TECHNICAL_PROFILE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(?:github|gitlab|git|гит[ -]?(?:хаб|лаб)\w*|пулл?[ -](?:реквест|риквест)\w*|юнит[ -]тест\w*|б[эе]к[ -]?[эе]нд\w*|фронт[ -]?[эе]нд\w*|docker|докер\w*|kubernetes|кубернетес\w*|репозитор\w*|коммит\w*|депло\w*|рефактор\w*|typescript|тайпскрипт\w*|react|npm|localhost|codex|openai|chatgpt|mcp|api|апи|t3 code|pr|ci/cd)\b",
    )
    .expect("technical profile regex")
});

static WORD_PATTERN: &str = r"[A-Za-zА-ЯЁа-яё]+(?:[-.][A-Za-zА-ЯЁа-яё]+)*";

pub const WORD_PATTERN_FOR_TESTS: &str = WORD_PATTERN;

struct PersonalRegexes {
    word_full: Regex,
    risk: Regex,
    long_ascii: Regex,
}

static PERSONAL_REGEXES: Lazy<PersonalRegexes> = Lazy::new(|| {
    PersonalRegexes {
    word_full: Regex::new(&format!(
        r"^(?:{WORD_PATTERN})(?: (?:{WORD_PATTERN})){{0,3}}$"
    ))
    .expect("personal word regex"),
    risk: Regex::new(
        r"(?i)\b(?:не|ни|нет|да|ли|или|и|без|нельзя|никогда|никто|только|кроме|до|после|вместо|все|всё|стоп|main|master|dev|prod|production|staging|true|false|not|no|yes|delete|drop|push|force|reset|remove|rm|(?:удал|отмен|сотр|публику|выключ|включ|запрет|разреш|плат|перевед|запуст|отправ|слей|смёрж|смерж|добав|запуш|меня|останов|сохран)\w*)\b",
    )
    .expect("personal risk regex"),
    long_ascii: Regex::new(r"[a-zA-Z]{22}").expect("personal long ascii regex"),
}
});

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PersonalRule {
    pub a: String,
    pub b: String,
    #[serde(default)]
    pub n: i64,
    #[serde(default = "default_active_state")]
    pub state: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
}

fn default_active_state() -> String {
    "active".to_string()
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PersonalState {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub rules: Vec<PersonalRule>,
}

fn default_enabled() -> bool {
    true
}

impl Default for PersonalState {
    fn default() -> Self {
        Self {
            enabled: true,
            rules: Vec::new(),
        }
    }
}

pub fn valid_personal_pair(a: &str, b: &str) -> bool {
    if a == b {
        return false;
    }
    [a, b].into_iter().all(|value| {
        let length = value.chars().count();
        (2..=44).contains(&length)
            && PERSONAL_REGEXES.word_full.is_match(value)
            && !matches_secret(value)
            && !PERSONAL_REGEXES.risk.is_match(value)
            && !PERSONAL_REGEXES.long_ascii.is_match(value)
    })
}

fn active_rule(rule: &PersonalRule) -> bool {
    rule.state == "active" && valid_personal_pair(&rule.a, &rule.b)
}

fn rule_scope(rule: &PersonalRule) -> String {
    if let Some(scope) = &rule.scope {
        return scope.clone();
    }
    if rule.source.as_deref() == Some("evolve") {
        "code".to_string()
    } else {
        "all".to_string()
    }
}

/// Read `personal.json`; missing file defaults to `{enabled: true, rules: []}`.
pub fn read_personal_state(hooks_dir: &Path) -> Result<PersonalState, String> {
    let path = hooks_dir.join("personal.json");
    match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|error| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(PersonalState::default()),
        Err(error) => Err(error.to_string()),
    }
}

fn protect_regex() -> &'static Regex {
    static RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            r#"(?P<fence>```[\s\S]*?```)|(?P<inline>`[^`\n]*`)|(?P<url>https?://\S+)|(?P<email>[^\s@]+@[^\s@]+)|(?P<abs>(?:/|\./|~/)\S+)|(?P<slash>[\w-]+(?:/[\w.-]+)+)|(?P<file>[\w-]+\.(?:tsx?|jsx?|py|json|md|swift|rs|css|html|yaml|yml)\b)"#,
        )
        .expect("protect regex")
    });
    &RE
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

pub fn protect_spans(text: &str) -> (String, Vec<String>) {
    let regex = protect_regex();
    let mut protected = Vec::<String>::new();
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    for captures in regex.captures_iter(text) {
        let Some(found) = captures.get(0) else {
            continue;
        };
        let name = captures
            .name("fence")
            .or_else(|| captures.name("inline"))
            .or_else(|| captures.name("url"))
            .or_else(|| captures.name("email"))
            .map(|_| "always")
            .or_else(|| captures.name("abs").map(|_| "abs"))
            .or_else(|| captures.name("slash").map(|_| "slash"))
            .or_else(|| captures.name("file").map(|_| "file"))
            .unwrap_or("always");
        let prev = text[..found.start()].chars().next_back();
        let valid = match name {
            "abs" => prev.is_none_or(char::is_whitespace),
            "slash" | "file" => prev.is_none_or(|ch| !is_word_char(ch)),
            _ => true,
        };
        if !valid {
            out.push_str(&text[last..found.end()]);
            last = found.end();
            continue;
        }
        out.push_str(&text[last..found.start()]);
        let index = protected.len();
        protected.push(found.as_str().to_string());
        out.push('\u{E000}');
        out.push_str(&index.to_string());
        out.push('\u{E001}');
        last = found.end();
    }
    out.push_str(&text[last..]);
    (out, protected)
}

pub fn restore_spans(text: &str, protected: &[String]) -> String {
    static RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"\u{E000}([0-9]{1,6})\u{E001}").expect("restore regex"));
    RE.replace_all(text, |captures: &regex::Captures<'_>| {
        let Some(index) = captures
            .get(1)
            .and_then(|value| value.as_str().parse::<usize>().ok())
        else {
            return captures
                .get(0)
                .map(|value| value.as_str().to_string())
                .unwrap_or_default();
        };
        protected.get(index).cloned().unwrap_or_else(|| {
            captures
                .get(0)
                .map(|value| value.as_str().to_string())
                .unwrap_or_default()
        })
    })
    .into_owned()
}

fn protect_regex_for_rules() -> &'static Regex {
    static RE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"```[\s\S]*?```|`[^`\n]*`|\S*[/@=]\S*").expect("rule protection regex")
    });
    &RE
}

fn protect_rule_tokens(text: &str) -> (String, Vec<String>) {
    let mut protected = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for found in protect_regex_for_rules().find_iter(text) {
        out.push_str(&text[last..found.start()]);
        let index = protected.len();
        protected.push(found.as_str().to_string());
        out.push('\u{E000}');
        out.push_str(&index.to_string());
        out.push('\u{E001}');
        last = found.end();
    }
    out.push_str(&text[last..]);
    (out, protected)
}

struct CompiledScopeRules {
    rules: HashMap<String, String>,
    regex: Regex,
}

struct CachedPersonal {
    path: PathBuf,
    mtime: Option<SystemTime>,
    enabled: bool,
    active_rules: Vec<PersonalRule>,
    compiled_by_ctx: HashMap<String, Option<Arc<CompiledScopeRules>>>,
}

static PERSONAL_CACHE: Mutex<Option<CachedPersonal>> = Mutex::new(None);

struct CachedContexts {
    path: PathBuf,
    mtime: Option<SystemTime>,
    value: Option<Value>,
}

static CONTEXTS_CACHE: Mutex<Option<CachedContexts>> = Mutex::new(None);

const BUNDLE_ID_CACHE_TTL: Duration = Duration::from_millis(250);
static BUNDLE_ID_CACHE: Mutex<Option<(Instant, String)>> = Mutex::new(None);

fn compile_scope_rules(active: &[PersonalRule], ctx: &str) -> Option<Arc<CompiledScopeRules>> {
    let mut rules: HashMap<String, String> = HashMap::new();
    for scope in ["all", ctx] {
        for rule in active {
            if rule_scope(rule) == scope {
                rules.insert(rule.a.to_lowercase(), rule.b.clone());
            }
        }
    }
    if rules.is_empty() {
        return None;
    }
    let mut keys: Vec<&String> = rules.keys().collect();
    keys.sort_by(|left, right| {
        right
            .chars()
            .count()
            .cmp(&left.chars().count())
            .then_with(|| left.cmp(right))
    });
    let alternatives = keys
        .iter()
        .map(|key| regex::escape(key))
        .collect::<Vec<_>>()
        .join("|");
    let regex = Regex::new(&format!("(?i)(?:{alternatives})")).ok()?;
    Some(Arc::new(CompiledScopeRules { rules, regex }))
}

fn apply_compiled_rules(
    text: &str,
    compiled: &CompiledScopeRules,
) -> (String, Vec<(String, String)>) {
    if matches_secret(text)
        || text.starts_with("git ")
        || text.starts_with("$ ")
        || text.starts_with('/')
    {
        return (text.to_string(), Vec::new());
    }
    let (protected_text, protected) = protect_rule_tokens(text);
    let mut out = String::with_capacity(protected_text.len());
    let mut last = 0;
    let mut found = Vec::new();
    for matched in compiled.regex.find_iter(&protected_text) {
        let start = matched.start();
        let end = matched.end();
        let prev_ok = protected_text[..start]
            .chars()
            .next_back()
            .is_none_or(|ch| !(is_word_char(ch) || matches!(ch, '.' | '/' | '#' | '-')));
        let next_char = protected_text[end..].chars().next();
        let next_ok = match next_char {
            None => true,
            Some(ch) => {
                if is_word_char(ch) || ch == '/' || ch == '-' {
                    false
                } else if ch == '.' {
                    let after = protected_text[end + ch.len_utf8()..].chars().next();
                    !after.is_some_and(is_word_char)
                } else {
                    true
                }
            }
        };
        if !(prev_ok && next_ok) {
            continue;
        }
        out.push_str(&protected_text[last..start]);
        let word = matched.as_str();
        if let Some(replacement) = compiled.rules.get(&word.to_lowercase()) {
            found.push((word.to_string(), replacement.clone()));
            out.push_str(replacement);
        } else {
            out.push_str(word);
        }
        last = end;
    }
    out.push_str(&protected_text[last..]);
    let restored = restore_spans(&out, &protected);
    (restored, found)
}

/// Apply active personal rules from `personal.json` using an mtime-cached
/// compiled regex per scope. Returns `(updated_text, hits, enabled)`.
pub fn apply_personal_rules_cached(
    hooks_dir: &Path,
    text: &str,
    ctx: Option<&str>,
) -> (String, Vec<(String, String)>, bool) {
    let path = hooks_dir.join("personal.json");
    let mtime = std::fs::metadata(&path)
        .and_then(|meta| meta.modified())
        .ok();
    let ctx_key = ctx.unwrap_or("all").to_string();

    let (enabled, compiled) = {
        let Ok(mut guard) = PERSONAL_CACHE.lock() else {
            return match read_personal_state(hooks_dir) {
                Ok(state) => {
                    let enabled = state.enabled;
                    let (out, hits) = apply_personal_rules(text, &state, ctx);
                    (out, hits, enabled)
                }
                Err(_) => (text.to_string(), Vec::new(), false),
            };
        };
        let needs_reload = match guard.as_ref() {
            Some(cached) => cached.path != path || cached.mtime != mtime,
            None => true,
        };
        if needs_reload {
            match read_personal_state(hooks_dir) {
                Ok(state) => {
                    let active_rules = if state.enabled {
                        state
                            .rules
                            .into_iter()
                            .filter(active_rule)
                            .collect::<Vec<_>>()
                    } else {
                        Vec::new()
                    };
                    *guard = Some(CachedPersonal {
                        path,
                        mtime,
                        enabled: state.enabled,
                        active_rules,
                        compiled_by_ctx: HashMap::new(),
                    });
                }
                Err(_) => {
                    *guard = None;
                    return (text.to_string(), Vec::new(), false);
                }
            }
        }
        let Some(cached) = guard.as_mut() else {
            return (text.to_string(), Vec::new(), false);
        };
        if !cached.enabled || cached.active_rules.is_empty() {
            (cached.enabled, None)
        } else {
            let compiled = cached
                .compiled_by_ctx
                .entry(ctx_key.clone())
                .or_insert_with(|| compile_scope_rules(&cached.active_rules, &ctx_key))
                .clone();
            (cached.enabled, compiled)
        }
    };

    match compiled {
        Some(compiled) => {
            let (out, hits) = apply_compiled_rules(text, &compiled);
            (out, hits, enabled)
        }
        None => (text.to_string(), Vec::new(), enabled),
    }
}

/// Apply active personal rules from `personal.json` (port of `personal.apply`).
pub fn apply_personal_rules(
    text: &str,
    state: &PersonalState,
    ctx: Option<&str>,
) -> (String, Vec<(String, String)>) {
    if !state.enabled || state.rules.is_empty() {
        return (text.to_string(), Vec::new());
    }
    let ctx = ctx.unwrap_or("all");
    let active: Vec<PersonalRule> = state
        .rules
        .iter()
        .filter(|rule| active_rule(rule))
        .cloned()
        .collect();
    match compile_scope_rules(&active, ctx) {
        Some(compiled) => apply_compiled_rules(text, &compiled),
        None => (text.to_string(), Vec::new()),
    }
}

/// Read profile routing from `contexts.json` and bundle id.
pub fn profile_with_config(text: &str, contexts: &Value, bundle_id: Option<&str>) -> String {
    let Some(object) = contexts.as_object() else {
        return "general".to_string();
    };
    let Some(apps) = object.get("apps").and_then(Value::as_object) else {
        return "general".to_string();
    };
    let default = object
        .get("default")
        .and_then(Value::as_str)
        .unwrap_or("general")
        .to_string();
    if apps.is_empty() {
        return default;
    }
    let Some(bundle_id) = bundle_id.filter(|bundle| !bundle.is_empty()) else {
        return "general".to_string();
    };
    let mode = apps
        .get(&bundle_id.to_lowercase())
        .and_then(Value::as_str)
        .unwrap_or(default.as_str())
        .to_string();
    if mode == "mixed" {
        if TECHNICAL_PROFILE_RE.is_match(text) {
            "code".to_string()
        } else {
            "general".to_string()
        }
    } else {
        mode
    }
}

fn run_with_timeout(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut out = stdout;
        let mut buffer = Vec::new();
        let _ = out.read_to_end(&mut buffer);
        let _ = sender.send(buffer);
    });
    match receiver.recv_timeout(timeout) {
        Ok(buffer) => {
            let _ = child.wait();
            Some(String::from_utf8_lossy(&buffer).to_string())
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }
}

static BUNDLE_ID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"bundleID\s*=\s*"([^"]+)""#).expect("bundle id regex"));

/// Seed the frontmost-app cache with a fresh bundle id resolved from
/// NSWorkspace, avoiding two /usr/bin/lsappinfo spawns on the dictation path.
/// Empty ids are ignored so the cache is never poisoned with `None`.
pub fn set_frontmost_bundle_id_hint(bundle_id: &str) {
    let bundle_id = bundle_id.trim();
    if bundle_id.is_empty() {
        return;
    }
    if let Ok(mut cache) = BUNDLE_ID_CACHE.lock() {
        *cache = Some((Instant::now(), bundle_id.to_owned()));
    }
}

pub fn frontmost_bundle_id() -> Option<String> {
    if let Ok(cache) = BUNDLE_ID_CACHE.lock() {
        if let Some((cached_at, cached_id)) = cache.as_ref() {
            if cached_at.elapsed() < BUNDLE_ID_CACHE_TTL {
                return Some(cached_id.clone());
            }
        }
    }
    let query_started = Instant::now();
    let resolved = query_frontmost_bundle_id();
    if let Some(resolved) = resolved.as_ref() {
        if let Ok(mut cache) = BUNDLE_ID_CACHE.lock() {
            let keep_existing = cache
                .as_ref()
                .is_some_and(|(cached_at, _)| *cached_at > query_started);
            if !keep_existing {
                *cache = Some((query_started, resolved.clone()));
            }
        }
    }
    resolved
}

fn query_frontmost_bundle_id() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let front = run_with_timeout("/usr/bin/lsappinfo", &["front"], Duration::from_millis(500))?
            .trim()
            .to_string();
        if front.is_empty() {
            return None;
        }
        let info = run_with_timeout(
            "/usr/bin/lsappinfo",
            &["info", "-only", "bundleid", &front],
            Duration::from_millis(500),
        )?;
        let captures = BUNDLE_ID_RE.captures(&info)?;
        Some(captures.get(1)?.as_str().trim().to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn read_contexts_cached(hooks_dir: &Path) -> Option<Value> {
    let path = hooks_dir.join("contexts.json");
    let mtime = std::fs::metadata(&path)
        .and_then(|meta| meta.modified())
        .ok();
    if let Ok(mut guard) = CONTEXTS_CACHE.lock() {
        if let Some(cached) = guard.as_ref() {
            if cached.path == path && cached.mtime == mtime {
                return cached.value.clone();
            }
        }
        let value = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
        *guard = Some(CachedContexts {
            path,
            mtime,
            value: value.clone(),
        });
        return value;
    }
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
}

pub fn profile_text(hooks_dir: &Path, text: &str) -> String {
    let Some(value) = read_contexts_cached(hooks_dir) else {
        return "general".to_string();
    };
    let object = value.as_object();
    let apps_empty = object
        .and_then(|object| object.get("apps"))
        .and_then(Value::as_object)
        .is_none_or(|apps| apps.is_empty());
    if apps_empty {
        return object
            .and_then(|object| object.get("default"))
            .and_then(Value::as_str)
            .unwrap_or("general")
            .to_string();
    }
    let bundle = frontmost_bundle_id();
    let result = profile_with_config(text, &value, bundle.as_deref());
    if result.is_empty() {
        "general".to_string()
    } else {
        result
    }
}

pub fn metrics_digest(text: &str) -> String {
    super::route::sha256_hex(text.trim())
}

#[derive(Debug, Clone)]
pub struct EditorCallback {
    pub host: String,
    pub port: u16,
    pub bearer_token: String,
}

impl EditorCallback {
    pub fn new(port: u16, bearer_token: impl Into<String>) -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port,
            bearer_token: bearer_token.into(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HookSideEffects {
    pub editor: Option<EditorCallback>,
    pub register: bool,
    pub metrics: bool,
    pub personal_notify: bool,
}

impl HookSideEffects {
    pub fn with_editor(editor: EditorCallback) -> Self {
        Self {
            editor: Some(editor),
            register: true,
            metrics: true,
            personal_notify: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HookResult {
    pub text: String,
    pub ctx: String,
    pub hits: Vec<(String, String)>,
    pub learn: bool,
}

pub struct HookPipeline {
    hooks_dir: PathBuf,
    glossary: Glossary,
}

impl HookPipeline {
    pub fn new(hooks_dir: impl Into<PathBuf>) -> Self {
        Self {
            hooks_dir: hooks_dir.into(),
            glossary: Glossary::new(),
        }
    }

    pub fn hooks_dir(&self) -> &Path {
        &self.hooks_dir
    }

    pub fn glossary(&self) -> &Glossary {
        &self.glossary
    }

    /// Pure text transformation (no network / datagram side effects).
    pub fn transform(&self, text: &str, ctx_override: Option<&str>) -> HookResult {
        let ctx = ctx_override
            .map(str::to_string)
            .unwrap_or_else(|| profile_text(&self.hooks_dir, text));
        let (protected_text, protected) = protect_spans(text);
        let mut value = if ctx == "code" {
            replace_spoken_mcp(&protected_text)
        } else {
            protected_text
        };
        value = value
            .split('\n')
            .map(clean_dictated_pauses)
            .collect::<Vec<_>>()
            .join("\n");
        value = fix_punctuation_spacing(&value);
        let mut hits = Vec::new();
        if ctx == "code" {
            let (technical, technical_hits) = self.glossary.technical(&value);
            value = technical;
            hits.extend(technical_hits);
        }
        value = restore_spans(&value, &protected);

        let (updated, matched, enabled) =
            apply_personal_rules_cached(&self.hooks_dir, &value, Some(&ctx));
        value = updated;
        hits.extend(matched);
        let learn = enabled && !secret_regex().is_match(&value);

        HookResult {
            text: value,
            ctx,
            hits,
            learn,
        }
    }

    fn post_editor(editor: &EditorCallback, path: &str, body: &[u8]) -> Option<Vec<u8>> {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        let address = format!("{}:{}", editor.host, editor.port);
        let socket_address = address.parse::<std::net::SocketAddr>().ok()?;
        let mut stream =
            TcpStream::connect_timeout(&socket_address, Duration::from_millis(300)).ok()?;
        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            editor.bearer_token,
            body.len()
        );
        let mut request = head.into_bytes();
        request.extend_from_slice(body);
        stream.write_all(&request).ok()?;
        let mut response = Vec::new();
        let _ = stream.read_to_end(&mut response);
        Some(response)
    }

    fn record_metrics(&self, result: &HookResult, editor: &EditorCallback) {
        let text = if result.learn {
            result.text.as_str()
        } else {
            ""
        };
        let word_count = text.split_whitespace().count();
        let event = if text.chars().count() > 700 || word_count < 3 || text.contains('\n') {
            json!({"clear": true})
        } else {
            let hits: Vec<Value> = result
                .hits
                .iter()
                .map(|(word, replacement)| {
                    Value::Array(vec![
                        Value::String(word.clone()),
                        Value::String(replacement.clone()),
                    ])
                })
                .collect();
            json!({
                "digest": metrics_digest(text),
                "profile": result.ctx,
                "hits": hits,
            })
        };
        if let Ok(body) = serde_json::to_vec(&event) {
            let _ = Self::post_editor(editor, "/memory/event", &body);
        }
    }

    fn notify_personal(&self, result: &HookResult) {
        #[cfg(unix)]
        {
            let socket_path = self.hooks_dir.join("learn.sock");
            if !socket_path.exists() {
                return;
            }
            let mut text = if result.learn {
                result.text.clone()
            } else {
                String::new()
            };
            if text.chars().count() > 700
                || matches_secret(&text)
                || text.contains('\n')
                || text.split_whitespace().count() < 3
            {
                text.clear();
            }
            let payload = format!("H1:{text}");
            if let Ok(socket) = std::os::unix::net::UnixDatagram::unbound() {
                let _ = socket.set_nonblocking(true);
                let _ = socket.send_to(payload.as_bytes(), &socket_path);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = &result;
        }
    }

    /// Run the full active hook with optional side effects.
    pub fn process(
        &self,
        text: &str,
        ctx_override: Option<&str>,
        side_effects: &HookSideEffects,
    ) -> HookResult {
        let received = Instant::now();
        let result = self.transform(text, ctx_override);
        let _ = elapsed_ms(received);
        if let Some(editor) = side_effects.editor.as_ref() {
            if side_effects.metrics {
                self.record_metrics(&result, editor);
            }
            if side_effects.personal_notify {
                self.notify_personal(&result);
            }
            if side_effects.register {
                let _ = Self::post_editor(editor, "/voice/register", result.text.as_bytes());
            }
        }
        result
    }

    /// In-process hook: transform plus the local personal-learn datagram.
    /// Metrics and `/voice/register` are applied by the caller against
    /// `EditorService` so Handy never takes a localhost HTTP hop.
    pub fn process_native(&self, text: &str, ctx_override: Option<&str>) -> HookResult {
        let result = self.transform(text, ctx_override);
        self.notify_personal(&result);
        result
    }
}

/// Convenience helper matching the hook script's `metrics.record` event shape.
pub fn metrics_event(result: &HookResult) -> Value {
    let text = if result.learn {
        result.text.as_str()
    } else {
        ""
    };
    if text.chars().count() > 700 || text.split_whitespace().count() < 3 || text.contains('\n') {
        return json!({"clear": true});
    }
    let hits: Vec<Value> = result
        .hits
        .iter()
        .map(|(word, replacement)| json!([word, replacement]))
        .collect();
    json!({
        "digest": metrics_digest(text),
        "profile": result.ctx,
        "hits": hits,
    })
}

/// Kept for API parity with the server's `_ecache_norm` helper.
pub fn cache_norm(mode: &str, text: &str) -> String {
    edit_cache_norm(mode, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipeline_with_dir() -> (tempfile::TempDir, HookPipeline) {
        let dir = tempfile::tempdir().unwrap();
        let hooks = dir.path().join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        (dir, HookPipeline::new(hooks))
    }

    #[test]
    fn hook_pipeline_transforms_code_terms_and_keeps_protected_spans() {
        let (_dir, pipeline) = pipeline_with_dir();
        let result = pipeline.transform(
            "эм, ну проверь гитхаб экшенс в /tmp/гитхаб и `гитхаб` и CarView.tsx",
            Some("code"),
        );
        assert_eq!(result.ctx, "code");
        assert!(result.text.contains("GitHub Actions"), "{}", result.text);
        assert!(result.text.contains("/tmp/гитхаб"), "{}", result.text);
        assert!(result.text.contains("`гитхаб`"), "{}", result.text);
        assert!(result.text.contains("CarView.tsx"), "{}", result.text);
        assert!(!result.text.starts_with("эм"), "{}", result.text);
        assert!(result
            .hits
            .iter()
            .any(|(_, replacement)| replacement == "GitHub Actions"));
    }

    #[test]
    fn hook_pipeline_does_not_corrupt_normal_russian_words() {
        let (_dir, pipeline) = pipeline_with_dir();
        let input = "Ну, дом под сиди сервис запрос схема индекс конфликт";
        let result = pipeline.transform(input, Some("general"));
        assert_eq!(
            result.text,
            "Ну, дом под сиди сервис запрос схема индекс конфликт"
        );
        assert!(result.hits.is_empty());
    }

    #[test]
    fn hook_pipeline_general_ctx_skips_technical_dictionary() {
        let (_dir, pipeline) = pipeline_with_dir();
        let result = pipeline.transform("ну проверь гитхаб", Some("general"));
        assert_eq!(result.text, "ну проверь гитхаб");
        assert!(result.hits.is_empty());
    }

    #[test]
    fn hook_pipeline_protects_code_fences_and_urls_and_spoken_mcp() {
        let (_dir, pipeline) = pipeline_with_dir();
        let input = "эм си пи и https://example.com/гитхаб и ```гитхаб экшенс```";
        let result = pipeline.transform(input, Some("code"));
        assert!(result.text.contains("MCP"), "{}", result.text);
        assert!(
            result.text.contains("https://example.com/гитхаб"),
            "{}",
            result.text
        );
        assert!(
            result.text.contains("```гитхаб экшенс```"),
            "{}",
            result.text
        );
    }

    #[test]
    fn hook_pipeline_applies_scoped_personal_rules() {
        let (dir, pipeline) = pipeline_with_dir();
        let rules = json!({
            "enabled": true,
            "rules": [
                {"a": "пример", "b": "Example", "scope": "code", "state": "active"},
                {"a": "гитхаб", "b": "GitHub", "scope": "all", "state": "active"}
            ]
        });
        std::fs::write(
            dir.path().join("hooks").join("personal.json"),
            rules.to_string(),
        )
        .unwrap();
        let code = pipeline.transform("пример", Some("code"));
        assert_eq!(code.text, "Example");
        let general = pipeline.transform("пример", Some("general"));
        assert_eq!(general.text, "пример");
        let all = pipeline.transform("пример ги тхаб", Some("general"));
        assert_eq!(all.text, "пример ги тхаб");
    }

    #[test]
    fn hook_pipeline_validates_personal_rules_and_skips_secrets() {
        assert!(valid_personal_pair("пример", "Example"));
        assert!(!valid_personal_pair("пример", "пример"));
        assert!(!valid_personal_pair("не", "no"));
        assert!(!valid_personal_pair("main", "master"));
        let (_dir, pipeline) = pipeline_with_dir();
        let result = pipeline.transform("мой пароль sk-12345", Some("general"));
        assert_eq!(result.text, "мой пароль sk-12345");
        assert!(!result.learn);
    }

    #[test]
    fn profile_config_handles_mixed_apps_and_technical_words() {
        let config = json!({
            "apps": {
                "com.google.chrome": "mixed",
                "com.t3tools.t3code": "code",
                "ru.keepcoder.telegram": "general"
            },
            "default": "general"
        });
        assert_eq!(
            profile_with_config("обсудим планы", &config, Some("com.google.Chrome")),
            "general"
        );
        assert_eq!(
            profile_with_config("проверь git", &config, Some("com.google.Chrome")),
            "code"
        );
        assert_eq!(
            profile_with_config("привет", &config, Some("com.t3tools.t3code")),
            "code"
        );
        assert_eq!(
            profile_with_config("привет", &config, Some("unknown.app")),
            "general"
        );
        assert_eq!(profile_with_config("привет", &config, None), "general");
    }

    #[test]
    fn metrics_event_matches_hook_contract() {
        let result = HookResult {
            text: "Проверь логи сейчас".into(),
            ctx: "code".into(),
            hits: vec![("гитхаб".into(), "GitHub".into())],
            learn: true,
        };
        let event = metrics_event(&result);
        assert_eq!(event["profile"], "code");
        assert_eq!(event["hits"][0][0], "гитхаб");
        assert_eq!(event["digest"], metrics_digest("Проверь логи сейчас"));
        let short = HookResult {
            text: "Да".into(),
            ctx: "general".into(),
            hits: vec![],
            learn: true,
        };
        assert_eq!(metrics_event(&short), json!({"clear": true}));
    }

    #[test]
    fn process_posts_optional_register_callback() {
        use std::io::{Read, Write};
        let (dir, pipeline) = pipeline_with_dir();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 8192];
            let count = socket.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..count]).to_string();
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
            request
        });
        let side_effects = HookSideEffects {
            editor: Some(EditorCallback::new(port, "synthetic-token")),
            register: true,
            metrics: false,
            personal_notify: false,
        };
        let _ = dir;
        let result = pipeline.process("эм, проверь логи", Some("general"), &side_effects);
        assert_eq!(result.text, "Проверь логи");
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("POST /voice/register HTTP/1.1"),
            "{request}"
        );
        assert!(request.contains("Authorization: Bearer synthetic-token"));
        assert!(request.ends_with("Проверь логи"));
    }
}
