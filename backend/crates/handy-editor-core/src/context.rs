//! Port of `voice_context.py` and the server-side context/original stores:
//! bounded read-only vocabulary discovery, ephemeral stage timings, Handy
//! `<context>` parsing, rolling recent dictations, original RU transcripts,
//! and ASR hint matching.

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime};

pub const MAX_TERMS: usize = 160;
pub const CONTEXT_TTL: Duration = Duration::from_secs(60);
pub const WORKSPACE_TTL: Duration = Duration::from_secs(600);
pub const RECENT_TURNS_TTL: Duration = Duration::from_secs(180);
pub const RECENT_TURNS_MAX: usize = 3;
pub const ORIGINALS_MAX: usize = 500;

const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "vendor",
    "build",
    "target",
    "dist",
    "venv",
    "coverage",
    "generated",
    "out",
    "tmp",
    "cache",
    "logs",
    "fixtures",
    "__pycache__",
];
const SOURCE_EXTENSIONS: &[&str] = &[
    "ts", "tsx", "js", "jsx", "mjs", "py", "go", "rs", "swift", "java", "kt", "cs", "cpp", "h",
    "vue", "svelte", "rb",
];
const MANIFESTS: &[&str] = &[
    "package.json",
    "Cargo.toml",
    "pyproject.toml",
    "requirements.txt",
    "go.mod",
];

#[derive(Debug, Clone)]
pub struct ContextConfig {
    pub projects_dir: PathBuf,
    pub extra_roots: Vec<PathBuf>,
    pub kb_projects_dir: PathBuf,
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    let raw = raw.trim();
    if raw == "~" {
        return home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(raw)
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self::from_settings(None, &[], None)
    }
}

impl ContextConfig {
    pub fn from_settings(
        projects_dir: Option<&str>,
        context_roots: &[String],
        kb_projects_dir: Option<&str>,
    ) -> Self {
        let projects = std::env::var("HANDY_PROJECTS_DIR")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(|value| expand_tilde(&value))
            .or_else(|| {
                projects_dir
                    .filter(|value| !value.trim().is_empty())
                    .map(expand_tilde)
            })
            .unwrap_or_else(|| home_dir().join(".t3/projects"));

        let mut extra = Vec::new();
        if let Ok(raw) = std::env::var("HANDY_CONTEXT_ROOTS") {
            for entry in raw.split(':') {
                if !entry.trim().is_empty() {
                    extra.push(expand_tilde(entry));
                }
            }
        }
        for entry in context_roots {
            if !entry.trim().is_empty() {
                let path = expand_tilde(entry);
                if !extra.contains(&path) {
                    extra.push(path);
                }
            }
        }

        let kb = std::env::var("HANDY_KB_PROJECTS_DIR")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(|value| expand_tilde(&value))
            .or_else(|| {
                kb_projects_dir
                    .filter(|value| !value.trim().is_empty())
                    .map(expand_tilde)
            })
            .unwrap_or_else(|| home_dir().join("kb-vault/projects"));

        Self {
            projects_dir: projects,
            extra_roots: extra,
            kb_projects_dir: kb,
        }
    }
}

static PRIVATE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)secret|credential|private|password|passwd|api[_-]?key|access[_-]?key|token|keychain|auth[_-]?key|id_rsa|id_ed25519|^env(?:\.|$)|^sk[-_]|^gh[pousr]_",
    )
    .expect("private component regex")
});
static WORD_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[a-zA-Zа-яА-ЯёЁ][a-zA-Zа-яА-ЯёЁ0-9_-]{1,39}$").expect("word regex"));
static HASH_LIKE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\d{6}|[a-fA-F\d]{12}|[A-Za-z0-9]{24,}\d").expect("hash-like regex"));
static DECL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?m)^[ \t]*(?:(?:export|default|public|private|protected|static|async|abstract|pub|open)\s+)*(?:(?:(?:class|interface|struct|enum|type|function|def|fn|func)\s+(?:\([^()\n]*\)\s*)?)|(?:(?:const|let)\s+))([\w]+)",
    )
    .expect("declaration regex")
});
static DISTINCTIVE_NAME_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[a-z][A-Z]|[_-]").expect("distinctive name regex"));
static KB_FIELD_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?m)^(id|status|tags|title):[ \t]*(.*)$").expect("kb field regex"));
static TITLE_WORD_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\w-]+").expect("title word regex"));
static GO_DEP_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?m)^\s*(?:require\s+)?[\w./-]+/([\w-]+)\s+v\d").expect("go dep regex")
});
static REQ_DEP_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?m)^([\w-]+)(?:[<>=!~\[;\s]|$)").expect("requirements regex"));
static PROJECT_DEP_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"["']([\w-]+)[<>=!~\[;"']"#).expect("project dep regex"));
static HANDY_CONTEXT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?s)^\s*<context>\s*(.*?)\s*</context>\s*<transcription>\s*(.*?)\s*</transcription>\s*$",
    )
    .expect("handy context regex")
});

pub fn has_cyrillic(text: &str) -> bool {
    text.chars()
        .any(|ch| matches!(ch, 'А'..='Я' | 'а'..='я' | 'Ё' | 'ё'))
}

pub fn elapsed_ms(start: Instant) -> f64 {
    let millis = start.elapsed().as_secs_f64() * 1000.0;
    (millis * 1000.0).round() / 1000.0
}

/// Split Handy's contextual message wrapper. Returns `(context, transcription)`.
pub fn split_handy_context(raw: &str) -> (Option<String>, String) {
    let Some(captures) = HANDY_CONTEXT_RE.captures(raw) else {
        return (None, raw.to_string());
    };
    let context_text = captures.get(1).map_or("", |m| m.as_str());
    let collapsed: String = context_text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let context = if collapsed.is_empty() {
        None
    } else {
        Some(collapsed.chars().take(300).collect())
    };
    let transcription = captures
        .get(2)
        .map_or("", |m| m.as_str())
        .trim()
        .to_string();
    (context, transcription)
}

fn current_uid() -> u32 {
    #[cfg(unix)]
    {
        unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

fn safe_parts(root: &Path, path: &Path) -> bool {
    let Some(parent) = root.parent() else {
        return false;
    };
    let Ok(relative) = path.strip_prefix(parent) else {
        return false;
    };
    relative.components().all(|component| match component {
        Component::Normal(part) => {
            let text = part.to_string_lossy();
            if text.starts_with('.') {
                return false;
            }
            let lower = text.to_lowercase();
            if SKIP_DIRS.iter().any(|skip| *skip == lower) {
                return false;
            }
            !PRIVATE_RE.is_match(&text)
        }
        Component::CurDir => true,
        _ => false,
    })
}

fn lstat_is_real_directory_chain(path: &Path) -> bool {
    let mut current = PathBuf::new();
    for (index, component) in path.components().enumerate() {
        match component {
            Component::RootDir => {
                current.push(Path::new(std::path::MAIN_SEPARATOR_STR));
            }
            Component::Prefix(prefix) => {
                current.push(prefix.as_os_str());
            }
            _ => {
                let _ = index;
                current.push(component.as_os_str());
                let Ok(metadata) = fs::symlink_metadata(&current) else {
                    return false;
                };
                if !metadata.file_type().is_dir() {
                    return false;
                }
            }
        }
    }
    true
}

/// Authorize real top-level project directories, never symlink aliases.
pub fn authorize_project(config: &ContextConfig, cwd: &str) -> Option<PathBuf> {
    if cwd.is_empty()
        || cwd.chars().count() > 1024
        || cwd.chars().any(|ch| ch.is_control() || ch == '\u{FFFD}')
    {
        return None;
    }
    let path = Path::new(cwd);
    if !path.is_absolute() {
        return None;
    }

    let mut root: Option<PathBuf> = None;
    for extra in &config.extra_roots {
        if path.starts_with(extra) {
            root = Some(extra.clone());
            break;
        }
    }
    let root = match root {
        Some(root) => Some(root),
        None => {
            if path != config.projects_dir && path.starts_with(&config.projects_dir) {
                let suffix = path.strip_prefix(&config.projects_dir).ok()?;
                let first = suffix.components().next()?;
                match first {
                    Component::Normal(name) => Some(config.projects_dir.join(name)),
                    _ => None,
                }
            } else {
                None
            }
        }
    }?;

    if !safe_parts(&root, path) {
        return None;
    }
    if !lstat_is_real_directory_chain(path) {
        return None;
    }
    let root_meta = fs::symlink_metadata(&root).ok()?;
    if !root_meta.file_type().is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if root_meta.uid() != current_uid() {
            return None;
        }
    }
    let git_meta = fs::symlink_metadata(root.join(".git")).ok()?;
    if !git_meta.file_type().is_dir() {
        return None;
    }
    Some(root)
}

/// Read a capped prefix, never pipes, hardlinks or symlinked files.
pub fn read_capped(path: &Path, limit: usize) -> Vec<u8> {
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    let Ok(canonical_parent) = fs::canonicalize(parent) else {
        return Vec::new();
    };
    if canonical_parent != parent {
        return Vec::new();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let open = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path);
        let Ok(file) = open else {
            return Vec::new();
        };
        let Ok(info) = file.metadata() else {
            return Vec::new();
        };
        if !info.is_file() || info.nlink() != 1 || info.uid() != current_uid() {
            return Vec::new();
        }
        let amount = (limit as u64).min(info.len()) as usize;
        let mut buffer = Vec::with_capacity(amount);
        if file.take(amount as u64).read_to_end(&mut buffer).is_err() {
            return Vec::new();
        }
        buffer
    }
    #[cfg(not(unix))]
    {
        let Ok(metadata) = fs::symlink_metadata(path) else {
            return Vec::new();
        };
        if !metadata.file_type().is_file() {
            return Vec::new();
        }
        let Ok(file) = fs::File::open(path) else {
            return Vec::new();
        };
        let amount = (limit as u64).min(metadata.len()) as usize;
        let mut buffer = Vec::with_capacity(amount);
        if file.take(amount as u64).read_to_end(&mut buffer).is_err() {
            return Vec::new();
        }
        buffer
    }
}

fn find_rg() -> Option<PathBuf> {
    let is_exec = |path: &Path| {
        let Ok(metadata) = fs::metadata(path) else {
            return false;
        };
        if !metadata.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            metadata.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            true
        }
    };
    if let Ok(path) = std::env::var("PATH") {
        for dir in path.split(':') {
            let candidate = Path::new(dir).join("rg");
            if !dir.is_empty() && is_exec(&candidate) {
                return Some(candidate);
            }
        }
    }
    for candidate in ["/opt/homebrew/bin/rg", "/usr/local/bin/rg"] {
        let path = PathBuf::from(candidate);
        if is_exec(&path) {
            return Some(path);
        }
    }
    None
}

fn files_under(root: &Path, deadline: Instant) -> Vec<PathBuf> {
    let Some(rg_bin) = find_rg() else {
        return Vec::new();
    };
    let mut command = std::process::Command::new(rg_bin);
    command
        .arg("--no-config")
        .arg("--files")
        .arg("--null")
        .arg("--no-follow")
        .arg("--no-ignore-parent")
        .arg("--one-file-system")
        .arg("--threads=1")
        .arg("--max-depth=12");
    for name in SKIP_DIRS {
        command.arg(format!("--glob=!**/{name}/**"));
    }
    command
        .current_dir(root)
        .env_clear()
        .env("HOME", home_dir())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return Vec::new();
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        return Vec::new();
    };
    let (sender, receiver) = std::sync::mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut out = stdout;
        let mut buffer = Vec::new();
        let _ = out
            .by_ref()
            .take((128 * 8192) as u64)
            .read_to_end(&mut buffer);
        let _ = sender.send(buffer);
    });
    let remaining = deadline.saturating_duration_since(Instant::now());
    let data = match receiver.recv_timeout(remaining) {
        Ok(data) => {
            let _ = child.wait();
            data
        }
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            receiver
                .recv_timeout(Duration::from_millis(100))
                .unwrap_or_default()
        }
    };

    let mut result = Vec::new();
    let mut entries: Vec<&[u8]> = data.split(|byte| *byte == 0).collect();
    entries.pop(); // trailing partial entry after the final NUL
    for entry in entries {
        if entry.is_empty() {
            continue;
        }
        #[cfg(unix)]
        let name = {
            use std::os::unix::ffi::OsStrExt;
            std::ffi::OsStr::from_bytes(entry).to_os_string()
        };
        #[cfg(not(unix))]
        let name = std::ffi::OsString::from(String::from_utf8_lossy(entry).into_owned());
        let path = PathBuf::from(name);
        if path.is_absolute()
            || path
                .components()
                .any(|c| !matches!(c, Component::Normal(_)))
        {
            continue;
        }
        let safe = path.components().all(|component| match component {
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if text.starts_with('.') {
                    return false;
                }
                let lower = text.to_lowercase();
                if SKIP_DIRS.iter().any(|skip| *skip == lower) {
                    return false;
                }
                !PRIVATE_RE.is_match(&text)
            }
            _ => false,
        });
        if !safe {
            continue;
        }
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let extension = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_string())
            .unwrap_or_default();
        if MANIFESTS.contains(&file_name.as_str())
            || SOURCE_EXTENSIONS.contains(&extension.as_str())
        {
            result.push(path);
        }
    }
    result
}

fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    data.get(offset..offset + 4)
        .map(|bytes| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn be_u16(data: &[u8], offset: usize) -> Option<u16> {
    data.get(offset..offset + 2)
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// Read Git v2/v3 tracked path mtimes without executing Git or any filters.
fn git_index(root: &Path) -> HashMap<Vec<u8>, (u32, u32)> {
    let data = read_capped(&root.join(".git").join("index"), 2 << 20);
    if data.len() < 12 || data[..4] != *b"DIRC" {
        return HashMap::new();
    }
    let Some(version) = be_u32(&data, 4) else {
        return HashMap::new();
    };
    let Some(count) = be_u32(&data, 8) else {
        return HashMap::new();
    };
    if version != 2 && version != 3 {
        return HashMap::new();
    }
    let mut result = HashMap::new();
    let mut pos = 12usize;
    for _ in 0..count.min(12_000) {
        if pos + 62 >= data.len() {
            break;
        }
        let Some(flags) = be_u16(&data, pos + 60) else {
            break;
        };
        let start = pos + if flags & 0x40 != 0 { 64 } else { 62 };
        let search_end = (start + 1024).min(data.len());
        let Some(relative_end) = data[start..search_end].iter().position(|byte| *byte == 0) else {
            break;
        };
        let end = start + relative_end;
        let Some(seconds) = be_u32(&data, pos + 8) else {
            break;
        };
        let Some(nanos) = be_u32(&data, pos + 12) else {
            break;
        };
        result.insert(data[start..end].to_vec(), (seconds, nanos));
        let length = (end + 8 - pos) & !7usize;
        if length == 0 {
            break;
        }
        pos += length;
        if pos > data.len() {
            break;
        }
    }
    result
}

fn read_text_capped(path: &Path, limit: usize) -> String {
    String::from_utf8_lossy(&read_capped(path, limit)).into_owned()
}

fn dependencies(path: &Path) -> Vec<String> {
    let raw = read_text_capped(path, 65536);
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut result = Vec::new();
    if name == "package.json" {
        let Ok(serde_json::Value::Object(object)) = serde_json::from_str(&raw) else {
            return result;
        };
        for section in ["dependencies", "devDependencies", "peerDependencies"] {
            if let Some(serde_json::Value::Object(entries)) = object.get(section) {
                for key in entries.keys() {
                    result.push(key.rsplit('/').next().unwrap_or(key).to_string());
                }
            }
        }
    } else if name == "go.mod" {
        for capture in GO_DEP_RE.captures_iter(&raw) {
            if let Some(found) = capture.get(1) {
                result.push(found.as_str().to_string());
            }
        }
    } else if name == "requirements.txt" {
        for capture in REQ_DEP_RE.captures_iter(&raw) {
            if let Some(found) = capture.get(1) {
                result.push(found.as_str().to_string());
            }
        }
    } else {
        let mut section = String::new();
        for line in raw.lines() {
            if line.starts_with('[') {
                section = line.trim_matches(['[', ']', ' ']).to_string();
            } else if section.ends_with("dependencies") {
                let key = line.split('=').next().unwrap_or("").trim();
                if !key.is_empty() {
                    result.push(key.to_string());
                }
            } else if section == "project" && line.starts_with("dependencies") {
                for capture in PROJECT_DEP_RE.captures_iter(line) {
                    if let Some(found) = capture.get(1) {
                        result.push(found.as_str().to_string());
                    }
                }
            }
        }
    }
    result
}

fn kb_terms(kb_dir: &Path, root: &Path) -> Vec<String> {
    let Some(slug) = root
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
    else {
        return Vec::new();
    };
    let card = read_text_capped(&kb_dir.join(format!("{slug}.md")), 4096);
    let Some(split) = card.find("\n---\n") else {
        return Vec::new();
    };
    let header = &card[..split];
    if !header.starts_with("---\n") {
        return Vec::new();
    }
    let mut fields = HashMap::new();
    for capture in KB_FIELD_RE.captures_iter(header) {
        if let (Some(key), Some(value)) = (capture.get(1), capture.get(2)) {
            fields.insert(key.as_str().to_string(), value.as_str().to_string());
        }
    }
    if fields.get("id").map(String::as_str) != Some(&format!("projects/{slug}"))
        || fields.get("status").map(String::as_str) != Some("active")
    {
        return Vec::new();
    }
    let mut words = Vec::new();
    if let Some(tags) = fields.get("tags") {
        for tag in tags.trim_matches(['[', ']']).split(',') {
            let cleaned = tag.trim_matches([' ', '"', '\'']).to_string();
            if !cleaned.is_empty() {
                words.push(cleaned);
            }
        }
    }
    if let Some(title) = fields.get("title") {
        for found in TITLE_WORD_RE.find_iter(title) {
            words.push(found.as_str().to_string());
        }
    }
    words
}

struct OrderedTerms {
    keys: Vec<String>,
    values: Vec<String>,
    index: HashMap<String, usize>,
}

impl OrderedTerms {
    fn new() -> Self {
        Self {
            keys: Vec::new(),
            values: Vec::new(),
            index: HashMap::new(),
        }
    }

    fn add(&mut self, word: &str) {
        if !WORD_RE.is_match(word) || PRIVATE_RE.is_match(word) || HASH_LIKE_RE.is_match(word) {
            return;
        }
        let key = word.to_lowercase();
        if self.index.contains_key(&key) {
            return;
        }
        self.index.insert(key.clone(), self.keys.len());
        self.keys.push(key);
        self.values.push(word.to_string());
    }

    fn set_value(&mut self, word: &str, value: &str) {
        let key = word.to_lowercase();
        if let Some(index) = self.index.get(&key).copied() {
            self.values[index] = value.to_string();
        }
    }

    fn contains(&self, word: &str) -> bool {
        self.index.contains_key(&word.to_lowercase())
    }

    fn len(&self) -> usize {
        self.keys.len()
    }
}

fn add_source(terms: &mut OrderedTerms, path: &Path) {
    let Some(file_name) = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
    else {
        return;
    };
    let Some(file_stem) = path
        .file_stem()
        .map(|name| name.to_string_lossy().to_string())
    else {
        return;
    };
    let stem = file_stem
        .split('.')
        .next()
        .unwrap_or(&file_stem)
        .to_string();
    terms.add(&stem);
    if terms.contains(&stem) && file_stem == stem && DISTINCTIVE_NAME_RE.is_match(&stem) {
        terms.set_value(&stem, &file_name);
    }
}

fn file_mtime_parts(metadata: &fs::Metadata) -> (u32, u32, u128) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let seconds = metadata.mtime().max(0) as u32;
        let nanos = metadata.mtime_nsec().max(0) as u32;
        let total = metadata.mtime() as i128 * 1_000_000_000i128 + metadata.mtime_nsec() as i128;
        (seconds, nanos, total.max(0) as u128)
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        (0, 0, 0)
    }
}

fn file_is_regular_single_link(metadata: &fs::Metadata) -> bool {
    if !metadata.file_type().is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink() == 1 && metadata.uid() == current_uid()
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub fn scan_repository_vocabulary(root: &Path) -> Vec<String> {
    scan_project(None, root)
}

fn scan_project(config: Option<&ContextConfig>, root: &Path) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_millis(350);
    let files_deadline = deadline
        .checked_sub(Duration::from_millis(120))
        .unwrap_or(deadline);
    let mut terms = OrderedTerms::new();

    if let Some(name) = root
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
    {
        terms.add(&name);
    }
    let head = read_text_capped(&root.join(".git").join("HEAD"), 256)
        .trim()
        .to_string();
    if let Some(branch) = head.strip_prefix("ref: refs/heads/") {
        if !PRIVATE_RE.is_match(&head) {
            let parts: Vec<&str> = branch.split('/').collect();
            let skip = parts.len().saturating_sub(4);
            for word in &parts[skip..] {
                terms.add(word);
            }
        }
    }
    for word in config
        .into_iter()
        .flat_map(|config| kb_terms(&config.kb_projects_dir, root))
    {
        terms.add(&word);
        if terms.len() >= 28 {
            break;
        }
    }

    let tracked = git_index(root);
    let mut sources: Vec<(bool, u128, PathBuf)> = Vec::new();
    let mut manifests: Vec<PathBuf> = Vec::new();
    for relative in files_under(root, files_deadline) {
        if Instant::now() >= files_deadline || sources.len() >= 5000 {
            break;
        }
        let path = root.join(&relative);
        let file_name = relative
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if MANIFESTS.contains(&file_name.as_str()) {
            manifests.push(path);
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !file_is_regular_single_link(&metadata) {
            continue;
        }
        let (seconds, nanos, mtime_ns) = file_mtime_parts(&metadata);
        let relative_bytes = os_path_bytes(&relative);
        let changed = tracked.get(&relative_bytes) != Some(&(seconds, nanos));
        sources.push((changed, mtime_ns, path));
    }
    sources.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| right.1.cmp(&left.1))
            .then_with(|| right.2.cmp(&left.2))
    });

    for (_, _, path) in sources.iter().take(32) {
        add_source(&mut terms, path);
    }

    manifests.sort_by_key(|path| path.components().count());
    for manifest in manifests.iter().take(12) {
        if Instant::now() >= deadline {
            break;
        }
        for dependency in dependencies(manifest) {
            terms.add(&dependency);
            if terms.len() >= 76 {
                break;
            }
        }
        if terms.len() >= 76 {
            break;
        }
    }

    for (_, _, path) in sources.iter().take(48) {
        if Instant::now() >= deadline || terms.len() >= MAX_TERMS {
            break;
        }
        let source = read_text_capped(path, 16384);
        for capture in DECL_RE.captures_iter(&source) {
            if let Some(word) = capture.get(1) {
                terms.add(word.as_str());
                if terms.len() >= MAX_TERMS {
                    break;
                }
            }
        }
    }

    for (_, _, path) in sources.iter().skip(32) {
        if terms.len() >= MAX_TERMS {
            break;
        }
        add_source(&mut terms, path);
    }

    terms.values.into_iter().take(MAX_TERMS).collect()
}

fn os_path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        path.to_string_lossy().as_bytes().to_vec()
    }
}

struct PendingRefresh {
    finished: Mutex<bool>,
    cond: Condvar,
    notify: tokio::sync::Notify,
}

impl PendingRefresh {
    fn new() -> Self {
        Self {
            finished: Mutex::new(false),
            cond: Condvar::new(),
            notify: tokio::sync::Notify::new(),
        }
    }

    fn complete(&self) {
        if let Ok(mut finished) = self.finished.lock() {
            *finished = true;
        }
        self.cond.notify_all();
        self.notify.notify_waiters();
    }
}

/// Bounded, read-only vocabulary discovery with warm TTL and cold coalescing.
pub struct ContextService {
    config: RwLock<ContextConfig>,
    cache: Arc<Mutex<HashMap<PathBuf, (Instant, Vec<String>)>>>,
    pending: Arc<Mutex<HashMap<PathBuf, Arc<PendingRefresh>>>>,
}

impl ContextService {
    pub fn new(config: ContextConfig) -> Self {
        Self {
            config: RwLock::new(config),
            cache: Arc::new(Mutex::new(HashMap::new())),
            pending: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn configure(&self, config: ContextConfig) {
        if let Ok(mut guard) = self.config.write() {
            *guard = config;
        }
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
    }

    pub fn config(&self) -> ContextConfig {
        self.config
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn clear_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.clear();
        }
    }

    fn refresh(
        config: ContextConfig,
        root: PathBuf,
        cache: Arc<Mutex<HashMap<PathBuf, (Instant, Vec<String>)>>>,
        pending: Arc<Mutex<HashMap<PathBuf, Arc<PendingRefresh>>>>,
    ) {
        let terms = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scan_project(Some(&config), &root)
        }))
        .unwrap_or_default();
        if let Ok(mut cache) = cache.lock() {
            if cache.len() >= 16 && !cache.contains_key(&root) {
                if let Some(first) = cache.keys().next().cloned() {
                    cache.remove(&first);
                }
            }
            cache.insert(root.clone(), (Instant::now(), terms));
        }
        if let Ok(mut pending) = pending.lock() {
            if let Some(done) = pending.remove(&root) {
                done.complete();
            }
        }
    }

    fn pending_done(&self, root: &Path, config: &ContextConfig) -> Option<Arc<PendingRefresh>> {
        let mut spawn_refresh = false;
        let done_handle;
        let Ok(mut pending) = self.pending.lock() else {
            return None;
        };
        if let Some(done) = pending.get(root) {
            done_handle = Some(Arc::clone(done));
        } else if pending.len() < 2 {
            let done = Arc::new(PendingRefresh::new());
            pending.insert(root.to_path_buf(), Arc::clone(&done));
            done_handle = Some(done);
            spawn_refresh = true;
        } else {
            done_handle = None;
        }
        drop(pending);
        if spawn_refresh {
            let config_clone = config.clone();
            let root_clone = root.to_path_buf();
            let cache = self.cache.clone();
            let pending = self.pending.clone();
            std::thread::spawn(move || {
                Self::refresh(config_clone, root_clone, cache, pending);
            });
        }
        done_handle
    }

    fn warm_terms(&self, root: &Path) -> Option<Option<Vec<String>>> {
        let cache = self.cache.lock().ok()?;
        if let Some((at, terms)) = cache.get(root) {
            if at.elapsed() < CONTEXT_TTL {
                return Some(Some(terms.clone()));
            }
        }
        None
    }

    /// Serve warm results immediately, coalescing cold requests and refreshes.
    pub fn context(&self, cwd: &str) -> Option<Vec<String>> {
        let config = self.config();
        let root = authorize_project(&config, cwd)?;
        if let Some(warm) = self.warm_terms(&root) {
            return warm;
        }
        let done_handle = self.pending_done(&root, &config);
        if let Some(warm) = self.warm_terms(&root) {
            return warm;
        }
        if let Some(done) = done_handle {
            if let Ok(finished) = done.finished.lock() {
                if !*finished {
                    let _ = done.cond.wait_timeout(finished, Duration::from_millis(400));
                }
            }
        }
        let cache = self.cache.lock().ok()?;
        Some(
            cache
                .get(&root)
                .map(|(_, terms)| terms.clone())
                .unwrap_or_default(),
        )
    }

    /// Async variant that waits with `Notify` instead of blocking a Tokio
    /// worker thread on a `Condvar`.
    pub async fn context_async(&self, cwd: &str) -> Option<Vec<String>> {
        let config = self.config();
        let root = authorize_project(&config, cwd)?;
        if let Some(warm) = self.warm_terms(&root) {
            return warm;
        }
        let done_handle = self.pending_done(&root, &config);
        if let Some(warm) = self.warm_terms(&root) {
            return warm;
        }
        if let Some(done) = done_handle {
            let deadline = tokio::time::Instant::now() + Duration::from_millis(400);
            loop {
                let notified = done.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                {
                    let finished = done
                        .finished
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if *finished {
                        break;
                    }
                }
                if tokio::time::timeout_at(deadline, notified).await.is_err() {
                    break;
                }
            }
        }
        let cache = self.cache.lock().ok()?;
        Some(
            cache
                .get(&root)
                .map(|(_, terms)| terms.clone())
                .unwrap_or_default(),
        )
    }
}

#[derive(Default)]
pub struct StageStore {
    entries: Mutex<Vec<(Vec<u8>, Instant, HashMap<String, f64>)>>,
}

impl StageStore {
    fn digest(text: &str) -> Vec<u8> {
        let normalized: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        Sha256::digest(normalized.as_bytes()).to_vec()
    }

    pub fn record(&self, text: &str, stages: &[(&str, f64)]) {
        let key = Self::digest(text);
        let now = Instant::now();
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let existing = entries
            .iter()
            .position(|(digest, _, _)| *digest == key)
            .map(|index| entries.remove(index));
        let mut merged = HashMap::new();
        let has_handoff = stages.iter().any(|(name, _)| *name == "handoffMs");
        if let Some((_, then, prior)) = existing {
            if !has_handoff && now.duration_since(then) < Duration::from_secs(300) {
                merged = prior;
            }
        }
        for (name, value) in stages {
            merged.insert((*name).to_string(), *value);
        }
        if entries.len() >= 128 {
            entries.remove(0);
        }
        entries.push((key, now, merged));
    }

    pub fn timings_for(&self, text: &str) -> HashMap<String, f64> {
        let key = Self::digest(text);
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match entries.iter().find(|(digest, _, _)| *digest == key) {
            Some((_, then, stages)) if then.elapsed() < Duration::from_secs(300) => stages.clone(),
            _ => HashMap::new(),
        }
    }

    pub fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
    }
}

pub struct WorkspaceTerms {
    inner: Mutex<(Option<Instant>, Vec<String>)>,
}

impl Default for WorkspaceTerms {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceTerms {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new((None, Vec::new())),
        }
    }

    pub fn set(&self, terms: &[String]) {
        let clean: Vec<String> = terms
            .iter()
            .map(|term| term.trim().to_string())
            .filter(|term| !term.is_empty())
            .take(45)
            .collect();
        if clean.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.inner.lock() {
            *guard = (Some(Instant::now()), clean);
        }
    }

    pub fn get(&self) -> Vec<String> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match &*guard {
            (Some(at), terms) if !terms.is_empty() && at.elapsed() <= WORKSPACE_TTL => {
                terms.clone()
            }
            _ => Vec::new(),
        }
    }
}

pub struct RecentTurns {
    inner: Mutex<Vec<(Instant, String, String)>>,
}

impl Default for RecentTurns {
    fn default() -> Self {
        Self::new()
    }
}

impl RecentTurns {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Vec::new()),
        }
    }

    pub fn record(&self, raw_ru: &str, out_en: &str) {
        let raw: String = raw_ru
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(140)
            .collect();
        let out: String = out_en
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(140)
            .collect();
        if raw.is_empty() || out.is_empty() {
            return;
        }
        if crate::glossary::matches_secret(&raw) || crate::glossary::matches_secret(&out) {
            return;
        }
        let now = Instant::now();
        let mut turns = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        turns.push((now, raw, out));
        let cutoff = Duration::from_secs(180);
        turns.retain(|(at, _, _)| at.elapsed() <= cutoff);
        if turns.len() > RECENT_TURNS_MAX {
            let excess = turns.len() - RECENT_TURNS_MAX;
            turns.drain(0..excess);
        }
    }

    pub fn context(&self) -> String {
        let turns = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let cutoff = Duration::from_secs(180);
        let items: Vec<&(Instant, String, String)> = turns
            .iter()
            .filter(|(at, _, _)| at.elapsed() <= cutoff)
            .collect();
        let start = items.len().saturating_sub(2);
        items[start..]
            .iter()
            .map(|(_, raw, out)| format!("{raw} => {out}"))
            .collect::<Vec<_>>()
            .join(" | ")
    }
}

fn save_snapshot(path: &Path, value: &serde_json::Value) {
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
            .set_permissions(fs::Permissions::from_mode(0o600));
    }
    let _ = file.persist(path);
}

pub fn originals_norm(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Server-side original RU transcript map used by `/voice/original` and
/// `/voice/original_meta`.
pub struct OriginalsStore {
    path: Option<PathBuf>,
    persist: std::sync::atomic::AtomicBool,
    map: Mutex<Vec<(String, String)>>,
}

impl OriginalsStore {
    pub fn new(path: Option<PathBuf>, persist: bool) -> Self {
        let store = Self {
            path,
            persist: std::sync::atomic::AtomicBool::new(persist),
            map: Mutex::new(Vec::new()),
        };
        store.load();
        store
    }

    pub fn set_persist(&self, persist: bool) {
        self.persist
            .store(persist, std::sync::atomic::Ordering::SeqCst);
    }

    fn persist_enabled(&self) -> bool {
        self.persist.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn load(&self) {
        if !self.persist_enabled() {
            return;
        }
        let Some(path) = &self.path else { return };
        let Ok(raw) = fs::read_to_string(path) else {
            return;
        };
        let Ok(serde_json::Value::Object(object)) = serde_json::from_str(&raw) else {
            return;
        };
        if let Ok(mut map) = self.map.lock() {
            for (key, value) in object {
                let Some(original) = value.as_str() else {
                    continue;
                };
                if original.trim().is_empty() {
                    continue;
                }
                if key.len() == 64
                    && key
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                {
                    continue;
                }
                let normalized = originals_norm(&key);
                if let Some(existing) = map.iter_mut().find(|(k, _)| *k == normalized) {
                    existing.1 = original.to_string();
                } else {
                    map.push((normalized, original.to_string()));
                }
            }
        }
    }

    /// Seed from `en_prompt\0<ru>` edit-cache keys.
    pub fn seed_from_edit_cache<'a>(&self, entries: impl Iterator<Item = (&'a str, &'a str)>) {
        if let Ok(mut map) = self.map.lock() {
            for (key, value) in entries {
                let Some(raw_ru) = key.strip_prefix("en_prompt\0") else {
                    continue;
                };
                let raw_ru = raw_ru.trim();
                if raw_ru.is_empty() || !has_cyrillic(raw_ru) || value.trim().is_empty() {
                    continue;
                }
                let normalized = originals_norm(value);
                if !map.iter().any(|(existing, _)| *existing == normalized) {
                    map.push((normalized, raw_ru.to_string()));
                }
            }
        }
    }

    pub fn put(&self, translated_text: &str, original_text: &str) {
        let original = original_text.trim();
        let norm_en = originals_norm(translated_text);
        if norm_en.is_empty() || original.is_empty() || !has_cyrillic(original) {
            return;
        }
        let snapshot = {
            let mut map = self
                .map
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(index) = map.iter().position(|(key, _)| *key == norm_en) {
                map.remove(index);
            } else if map.len() >= ORIGINALS_MAX {
                map.remove(0);
            }
            map.push((norm_en, original.to_string()));
            let mut object = serde_json::Map::new();
            for (key, value) in map.iter() {
                object.insert(key.clone(), serde_json::Value::String(value.clone()));
            }
            object
        };
        if self.persist_enabled() {
            if let Some(path) = &self.path {
                let value = serde_json::Value::Object(snapshot);
                let path = path.clone();
                std::thread::spawn(move || save_snapshot(&path, &value));
            }
        }
    }

    pub fn get(&self, text: &str) -> String {
        let norm = originals_norm(text);
        if norm.is_empty() {
            return String::new();
        }
        let map = self
            .map
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((_, original)) = map.iter().find(|(key, _)| *key == norm) {
            return original.clone();
        }
        let mut items: Vec<&(String, String)> = map
            .iter()
            .filter(|(key, _)| key.chars().count() >= 6)
            .collect();
        items.sort_by_key(|(key, _)| std::cmp::Reverse(key.len()));
        let mut used = vec![false; norm.len()];
        let mut matched: Vec<(usize, String)> = Vec::new();
        for (en_key, ru_val) in items {
            let mut start = 0;
            while let Some(offset) = norm[start..].find(en_key.as_str()) {
                let idx = start + offset;
                let end = idx + en_key.len();
                if !used[idx..end].iter().any(|flag| *flag) {
                    for flag in &mut used[idx..end] {
                        *flag = true;
                    }
                    matched.push((idx, ru_val.clone()));
                }
                start = end;
                if start >= norm.len() {
                    break;
                }
            }
        }
        if matched.is_empty() {
            return String::new();
        }
        matched.sort_by_key(|(index, _)| *index);
        matched
            .into_iter()
            .map(|(_, value)| value)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Detection of an aborted HTTP consumer without consuming request data.
/// Mirrors `voice_context.ClientDisconnected`.
#[cfg(unix)]
pub struct ClientDisconnected {
    fd: std::os::unix::io::RawFd,
}

#[cfg(unix)]
impl ClientDisconnected {
    pub fn new<F: std::os::unix::io::AsRawFd>(connection: &F) -> Self {
        Self {
            fd: connection.as_raw_fd(),
        }
    }

    pub fn is_set(&self) -> bool {
        let mut byte = 0u8;
        let result = unsafe {
            libc::recv(
                self.fd,
                &mut byte as *mut u8 as *mut libc::c_void,
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        if result == 0 {
            return true;
        }
        if result < 0 {
            let error = std::io::Error::last_os_error();
            let code = error.raw_os_error();
            return !(code == Some(libc::EAGAIN) || code == Some(libc::EWOULDBLOCK));
        }
        false
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AsrHintMatch {
    pub heard: String,
    pub means: String,
}

#[derive(Debug, Clone)]
struct ParsedHint {
    heard_terms: Vec<String>,
    means_terms: Vec<String>,
}

pub struct AsrHints {
    path: Option<PathBuf>,
    state: Mutex<(Option<SystemTime>, Vec<ParsedHint>)>,
}

impl AsrHints {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            state: Mutex::new((None, Vec::new())),
        }
    }

    fn load(&self) -> Vec<ParsedHint> {
        let Some(path) = &self.path else {
            return Vec::new();
        };
        let Ok(metadata) = fs::metadata(path) else {
            return Vec::new();
        };
        let Ok(modified) = metadata.modified() else {
            return Vec::new();
        };
        if let Ok(state) = self.state.lock() {
            if state.0 == Some(modified) && !state.1.is_empty() {
                return state.1.clone();
            }
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return self
                .state
                .lock()
                .map(|state| state.1.clone())
                .unwrap_or_default();
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return self
                .state
                .lock()
                .map(|state| state.1.clone())
                .unwrap_or_default();
        };
        let mut parsed = Vec::new();
        if let Some(items) = value.get("hints").and_then(serde_json::Value::as_array) {
            for item in items {
                let Some(object) = item.as_object() else {
                    continue;
                };
                let Some(heard_raw) = object.get("heard").and_then(serde_json::Value::as_str)
                else {
                    continue;
                };
                let Some(means_raw) = object.get("means").and_then(serde_json::Value::as_str)
                else {
                    continue;
                };
                let heard_terms: Vec<String> = heard_raw
                    .split('/')
                    .map(|part| part.trim().to_lowercase())
                    .filter(|part| !part.is_empty())
                    .collect();
                let means_terms: Vec<String> = means_raw
                    .split('/')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .collect();
                let primary = means_terms
                    .first()
                    .cloned()
                    .unwrap_or_else(|| means_raw.trim().to_string());
                if heard_terms.is_empty() || primary.is_empty() {
                    continue;
                }
                parsed.push(ParsedHint {
                    heard_terms,
                    means_terms,
                });
            }
        }
        if let Ok(mut state) = self.state.lock() {
            *state = (Some(modified), parsed.clone());
        }
        parsed
    }

    pub fn matches(&self, original_ru: &str, english_text: &str) -> Vec<AsrHintMatch> {
        if original_ru.is_empty() || english_text.is_empty() {
            return Vec::new();
        }
        let ru_low = original_ru.to_lowercase();
        let en_low = english_text.to_lowercase();
        let mut matches = Vec::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for hint in self.load() {
            let mut matched_heard = None;
            for term in &hint.heard_terms {
                if term.chars().count() < 2 {
                    continue;
                }
                if contains_term(&ru_low, term) {
                    matched_heard = Some(term.clone());
                    break;
                }
            }
            let Some(matched_heard) = matched_heard else {
                continue;
            };
            let mut matched_means = None;
            for means in &hint.means_terms {
                let core = trailing_skill_regex()
                    .replace(means.trim(), "")
                    .trim()
                    .to_string();
                if core.chars().count() >= 2 && en_low.contains(&core.to_lowercase()) {
                    matched_means = Some(core);
                    break;
                }
            }
            let Some(matched_means) = matched_means else {
                continue;
            };
            let key = (matched_heard.clone(), matched_means.to_lowercase());
            if !seen.insert(key) {
                continue;
            }
            matches.push(AsrHintMatch {
                heard: matched_heard,
                means: matched_means,
            });
            if matches.len() >= 6 {
                break;
            }
        }
        matches
    }
}

fn trailing_skill_regex() -> &'static Regex {
    static RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?i)\s+skill$").expect("skill suffix regex"));
    &RE
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn contains_term(haystack: &str, term: &str) -> bool {
    let mut start = 0;
    while let Some(offset) = haystack[start..].find(term) {
        let idx = start + offset;
        let end = idx + term.len();
        let prev_ok = haystack[..idx]
            .chars()
            .next_back()
            .is_none_or(|ch| !is_word_char(ch));
        let next_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|ch| !is_word_char(ch));
        if prev_ok && next_ok {
            return true;
        }
        start = idx + term.chars().next().map(char::len_utf8).unwrap_or(1);
        if start >= haystack.len() {
            break;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn cancel_abandoned_generation() {
        use std::os::unix::net::UnixStream;
        let (client, server) = UnixStream::pair().unwrap();
        let signal = ClientDisconnected::new(&server);
        assert!(!signal.is_set());
        client.shutdown(std::net::Shutdown::Write).unwrap();
        assert!(signal.is_set());
    }

    #[test]
    fn no_hardcoded_extra_roots_by_default() {
        let old = std::env::var("HANDY_CONTEXT_ROOTS").ok();
        std::env::remove_var("HANDY_CONTEXT_ROOTS");
        let config = ContextConfig::from_settings(None, &[], None);
        assert!(config.extra_roots.is_empty());
        if let Some(old) = old {
            std::env::set_var("HANDY_CONTEXT_ROOTS", old);
        }
    }

    #[test]
    fn splits_handy_context_wrapper() {
        let raw = "<context>\n{\"app\":\"Code\",\"window\":\"server.py\"}\n</context>\n\n<transcription>\nПривет, мир.\n</transcription>";
        let (ctx, text) = split_handy_context(raw);
        assert_eq!(
            ctx.as_deref(),
            Some("{\"app\":\"Code\",\"window\":\"server.py\"}")
        );
        assert_eq!(text, "Привет, мир.");

        let (ctx2, text2) = split_handy_context("Обычный текст без тегов.");
        assert_eq!(ctx2, None);
        assert_eq!(text2, "Обычный текст без тегов.");

        let (ctx3, text3) = split_handy_context(
            "<context>   </context>\n\n<transcription>Строка 1\nСтрока 2</transcription>",
        );
        assert_eq!(ctx3, None);
        assert_eq!(text3, "Строка 1\nСтрока 2");
    }

    #[test]
    fn repeated_utterances_do_not_inherit_old_stages() {
        let stages = StageStore::default();
        stages.record("check this", &[("handoffMs", 2.0), ("translationMs", 90.0)]);
        stages.record("check this", &[("routingMs", 5.0)]);
        let timings = stages.timings_for(" check  this ");
        assert_eq!(timings.get("handoffMs"), Some(&2.0));
        assert_eq!(timings.get("translationMs"), Some(&90.0));
        assert_eq!(timings.get("routingMs"), Some(&5.0));
        stages.record("check this", &[("handoffMs", 3.0)]);
        let timings = stages.timings_for("check this");
        assert_eq!(timings.len(), 1);
        assert_eq!(timings.get("handoffMs"), Some(&3.0));
        assert!(stages.timings_for("unrelated").is_empty());
    }

    fn setup_project() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let project = base.join("projects").join("car");
        fs::create_dir_all(project.join(".git")).unwrap();
        fs::write(
            project.join(".git").join("HEAD"),
            "ref: refs/heads/feature/DriveHistory\n",
        )
        .unwrap();
        let kb = base.join("kb");
        fs::create_dir_all(&kb).unwrap();
        (tmp, project, kb)
    }

    #[test]
    fn project_scope_rejects_outside_traversal_private_and_symlinks() {
        let (_tmp, project, kb) = setup_project();
        let base = project.parent().unwrap().parent().unwrap().to_path_buf();
        let outside = base.join("other");
        fs::create_dir_all(outside.join(".git")).unwrap();
        fs::create_dir_all(project.parent().unwrap().join("not-project")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, project.parent().unwrap().join("alias")).unwrap();
            std::os::unix::fs::symlink(&outside, project.join("redirect")).unwrap();
        }
        let config = ContextConfig {
            projects_dir: project.parent().unwrap().to_path_buf(),
            extra_roots: Vec::new(),
            kb_projects_dir: kb,
        };
        for path in [
            outside.clone(),
            project.parent().unwrap().to_path_buf(),
            project.parent().unwrap().join("alias"),
            project.join("redirect"),
            project.join(".git"),
            project.parent().unwrap().join("not-project"),
            project.parent().unwrap().join("../car"),
        ] {
            assert!(
                authorize_project(&config, &path.to_string_lossy()).is_none(),
                "should reject {}",
                path.display()
            );
        }
        assert!(authorize_project(&config, "car").is_none());
        assert!(authorize_project(&config, &format!("{}/", project.display())).is_some());
        assert!(authorize_project(&config, &format!("{}\n", project.display())).is_none());

        let extra = base.join("extra").join("workspace");
        fs::create_dir_all(extra.join(".git")).unwrap();
        let mut with_extra = config.clone();
        with_extra.extra_roots = vec![extra.clone()];
        assert_eq!(
            authorize_project(&with_extra, &extra.to_string_lossy()),
            Some(extra)
        );
    }

    #[test]
    fn terms_are_identifiers_not_content() {
        if find_rg().is_none() {
            eprintln!("skipping: ripgrep not installed");
            return;
        }
        let (_tmp, project, kb) = setup_project();
        fs::create_dir_all(project.join("src")).unwrap();
        fs::write(
            project.join("src/CarView.tsx"),
            "export class GarageView {}\nexport async function loadCars() {}\nexport const saveCars = () => \"NeverShare\";\n",
        )
        .unwrap();
        fs::write(
            project.join("package.json"),
            serde_json::json!({
                "dependencies": {"@scope/Drizzle": "https://NeverShare"},
                "scripts": {"NeverShare": "NeverShare"}
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            kb.join("car.md"),
            "---\nid: projects/car\nstatus: active\ntags: [FleetDB, Поездка]\ntitle: Test Garage\nsummary: NeverShare\n---\nNeverShare",
        )
        .unwrap();
        fs::write(project.join(".gitignore"), "Ignored.py\n").unwrap();
        for name in ["Ignored.py", "credentials.py", "secrets.py", ".hidden.py"] {
            fs::write(project.join(name), "def NeverShare(): pass\n").unwrap();
        }
        let outside = project.parent().unwrap().join("outside.py");
        fs::write(&outside, "class NeverShare: pass\n").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, project.join("Linked.py")).unwrap();
            fs::hard_link(&outside, project.join("HardLinked.py")).unwrap();
        }
        let config = ContextConfig {
            projects_dir: project.parent().unwrap().to_path_buf(),
            extra_roots: Vec::new(),
            kb_projects_dir: kb,
        };
        let service = ContextService::new(config);
        let terms = service
            .context(&project.join("src").to_string_lossy())
            .expect("authorized project");
        for expected in [
            "DriveHistory",
            "CarView.tsx",
            "GarageView",
            "loadCars",
            "saveCars",
            "Drizzle",
            "FleetDB",
            "Поездка",
        ] {
            assert!(
                terms.iter().any(|term| term == expected),
                "missing {expected}: {terms:?}"
            );
        }
        for forbidden in [
            "NeverShare",
            "Ignored",
            "Linked",
            "HardLinked",
            "credentials",
        ] {
            assert!(
                !terms.iter().any(|term| term.contains(forbidden)),
                "unexpected {forbidden}: {terms:?}"
            );
        }
        // Warm TTL serves the same vocabulary even if a new file appears.
        fs::write(project.join("src/AfterWarmup.py"), "def not_yet(): pass\n").unwrap();
        let again = service
            .context(&project.to_string_lossy())
            .expect("authorized project");
        assert_eq!(again, terms);
    }

    #[test]
    fn changed_file_precedes_newer_unchanged_files() {
        if find_rg().is_none() {
            return;
        }
        let (_tmp, project, kb) = setup_project();
        let mut entries: Vec<u8> = Vec::new();
        entries.extend_from_slice(b"DIRC");
        entries.extend_from_slice(&2u32.to_be_bytes());
        entries.extend_from_slice(&201u32.to_be_bytes());
        for i in 0..201usize {
            let path = project.join(format!("Component{i:03}.py"));
            fs::write(&path, format!("class Editor{i:03}: pass\n")).unwrap();
            set_file_mtime(&path, 1000 + i as i64);
            let name = format!("Component{i:03}.py").into_bytes();
            let index_mtime = if i == 0 { 500u32 } else { 1000 + i as u32 };
            let mut entry = Vec::new();
            entry.extend_from_slice(&[0u8; 8]);
            entry.extend_from_slice(&index_mtime.to_be_bytes());
            entry.extend_from_slice(&0u32.to_be_bytes());
            entry.extend_from_slice(&[0u8; 44]);
            entry.extend_from_slice(&(name.len() as u16).to_be_bytes());
            entry.extend_from_slice(&name);
            entry.push(0);
            while entry.len() % 8 != 0 {
                entry.push(0);
            }
            entries.extend_from_slice(&entry);
        }
        fs::write(project.join(".git").join("index"), entries).unwrap();
        let config = ContextConfig {
            projects_dir: project.parent().unwrap().to_path_buf(),
            extra_roots: Vec::new(),
            kb_projects_dir: kb,
        };
        let terms = ContextService::new(config)
            .context(&project.to_string_lossy())
            .unwrap();
        assert!(terms.len() <= MAX_TERMS);
        assert!(terms.iter().any(|term| term == "Component000"), "{terms:?}");
        assert!(terms.iter().any(|term| term == "Editor000"), "{terms:?}");
    }

    fn set_file_mtime(path: &Path, seconds: i64) {
        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;
            let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
                return;
            };
            let times = [
                libc::timespec {
                    tv_sec: seconds as libc::time_t,
                    tv_nsec: 0,
                },
                libc::timespec {
                    tv_sec: seconds as libc::time_t,
                    tv_nsec: 0,
                },
            ];
            unsafe {
                libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0);
            }
        }
        #[cfg(not(unix))]
        {
            let _ = (path, seconds);
        }
    }

    #[test]
    fn originals_match_exact_and_substrings_longest_first() {
        let store = OriginalsStore::new(None, false);
        store.put("Check the logs now", "Проверь логи сейчас");
        assert_eq!(store.get("check the logs now"), "Проверь логи сейчас");
        assert_eq!(
            store.get("Check the logs now please"),
            "Проверь логи сейчас"
        );
        assert_eq!(store.get("unrelated"), "");
        store.put("plain ascii", "ascii only");
        assert_eq!(store.get("plain ascii"), "");
    }

    #[test]
    fn asr_hints_match_heard_terms_and_means() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("asr_hints.json");
        fs::write(
            &path,
            serde_json::json!({
                "hints": [
                    {"heard": "пиар / пр", "means": "PR / pull request", "when": "git"},
                ]
            })
            .to_string(),
        )
        .unwrap();
        let hints = AsrHints::new(Some(path));
        let matches = hints.matches("открой пиар пожалуйста", "open the PR please");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].heard, "пиар");
        assert_eq!(matches[0].means, "PR");
    }

    #[test]
    fn recent_turns_skip_secrets_and_cap_ttl() {
        let turns = RecentTurns::new();
        turns.record("привет", "hello");
        turns.record("секрет bearer token", "secret");
        assert_eq!(turns.context(), "привет => hello");
    }

    #[test]
    fn context_xml_whitespace_normalization() {
        let raw =
            "<context>\n  app   Code \n </context>\n\n<transcription>\n  Hello  \n</transcription>";
        let (ctx, text) = split_handy_context(raw);
        assert_eq!(ctx.as_deref(), Some("app Code"));
        assert_eq!(text, "Hello");
    }

    #[test]
    fn git_index_parser_reads_v2_entries() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        let name = b"src/CarView.tsx";
        let mut data = Vec::new();
        data.extend_from_slice(b"DIRC");
        data.extend_from_slice(&2u32.to_be_bytes());
        data.extend_from_slice(&1u32.to_be_bytes());
        let start = data.len();
        data.extend_from_slice(&[0u8; 8]);
        data.extend_from_slice(&1234u32.to_be_bytes());
        data.extend_from_slice(&567u32.to_be_bytes());
        data.extend_from_slice(&[0u8; 44]);
        data.extend_from_slice(&(name.len() as u16).to_be_bytes());
        data.extend_from_slice(name);
        data.push(0);
        while (data.len() - start) % 8 != 0 {
            data.push(0);
        }
        fs::write(root.join(".git").join("index"), data).unwrap();
        let index = git_index(&root);
        assert_eq!(index.get(&name.to_vec()), Some(&(1234, 567)));
    }
}
