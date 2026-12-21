//! Port of `voice_route.py`: one-use handoff ticket and dual-language RU+EN
//! route classification with read-only/negation guards.

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

pub const ROUTE_MIN_CONFIDENCE: f64 = 0.80;
pub const VALID_LLM_ROUTES: &[&str] = &[
    "",
    "how",
    "why",
    "interrogate",
    "poteto-mode",
    "architect",
    "sharpen",
    "reframe",
];
pub const ROUTES: &[&str] = &[
    "",
    "how",
    "why",
    "interrogate",
    "poteto-mode",
    "architect",
    "sharpen",
    "reframe",
];

pub const SYSTEM_JSON: &str = r#"You are a strict, high-precision skill router for a coding assistant.
Return ONLY a compact JSON object: {"route": "<skill or empty>", "confidence": 0.0-1.0}

Available routes:
- "" (DEFAULT): general conversation, brainstorming ("let's think about...", "I'd like to build...", "how can we improve..."), short replies/follow-ups, simple git ops ("merge branches", "open PR"), small 1-line fixes, or anything uncertain.
- "how": read-only question asking how specific code/logic works in this project or where it lives.
- "why": read-only debugging question asking for the root cause of a specific bug, crash, or error in code/service.
- "interrogate": explicit PR review, code audit, security/edge-case audit, or adversarial testing.
- "poteto-mode": substantial multi-step feature implementation or refactor where full coding + verification is clearly requested (NEVER for brainstorming, read-only requests, small tweaks, or casual remarks).
- "architect": explicit system design, architectural trade-offs, RFC, or choosing between technical architectures.
- "sharpen": explicitly asking to rewrite/improve a prompt or technical spec itself (NOT editing prompt-generator code).
- "reframe": explicitly asking to rethink/reframe a problem from an expert or different perspective.

Precision rules:
1. When in doubt, ALWAYS return {"route": "", "confidence": 0.0}. False positives are much worse than returning "".
2. If the user says "let's think", "maybe we could", "I'd like to", "what do you think", or discusses ideas without commanding execution -> "".
3. If the user forbids edits / asks read-only -> NEVER "poteto-mode".
4. Output ONLY the JSON object, no markdown or explanation."#;

pub const SYSTEM: &str = r#"Классифицируй запрос пользователя одной цифрой 0-7:
0=обычный разговор, брейншторм, короткий ответ или общий вопрос (по умолчанию при сомнении)
1=как устроен код в проекте / где лежит в коде
2=причина бага, ошибки, сбоя, падения в коде или сервисе
3=код-ревью PR, аудит кода, жёсткая валидация/тестирование системы
4=крупная многошаговая реализация фичи/рефакторинга с проверкой (НЕ брейншторм, НЕ мелкая правка)
5=архитектура системы, выбор технического подхода, микросервисы
6=улучшить/переписать сам промпт или ТЗ (НЕ правка кода генератора промптов)
7=переосмыслить задачу с позиции эксперта / под другим углом
Ответь только одной цифрой."#;

pub const DIRECT: &[(&str, &str)] = &[
    (
        "poteto-mode",
        r"poteto[- ]?mode\b|пот[еэ]йт[оа][- ]?мод\w*|пот[еэ]т[оа][- ]?мод\w*|потейтамод\w*|патеитомот\w*|потейтомот\w*|по[- ]?мод\b",
    ),
    ("interrogate", r"interrogat\w*|интер+о?гейт\w*|интергейт\w*"),
    ("reflect", r"\breflect\b|рефлект(?:ор)?\b"),
    (
        "reframe",
        r"ре[йи]?фре[йи]?м\w*|ри[йи]?фре[йи]?м\w*|\breframe\b|переосмысл|(?:посмотр|взглян|разбер|оцен|подойд)\w*.{0,24}(?:с другой сторон|под другим угл|с другого ракурс)|rethink.{0,24}(?:different angle|another perspective|expert)",
    ),
    (
        "sharpen",
        r"шарпен\w*|\bsharpen\b|переформулир|перепиш\w* (?:мне |мой |этот )?(?:запрос|(?:промп?т|prompt)|\bтз\b)|(?:улучш|сформулир|состав|уточн|подготов|сделай|напиш|усил)\w*.{0,36}(?:(?:промп?т|prompt)|формулировк|техническое задание|\bтз\b)|(?:промп?т|prompt) (?:получше|для агента)|(?:rewrite|improve|sharpen) (?:this |my |the )?prompt\b",
    ),
    ("swarm", r"\bswarm\b|св[оа]рм\b"),
    (
        "arena",
        r"(?:через|запусти|в|используй|давай)\s+(?:арен[уеа]|arena)\b|(?:run|use|via)\s+arena\b",
    ),
    (
        "figure-it-out",
        r"figure[- ]?it[- ]?out\b|фигур[- ]?ит[- ]?аут",
    ),
    ("automate-me", r"automate[- ]?me\b|автомейт[- ]?ми"),
    (
        "blast-radius",
        r"бласт[- ]?радиус\w*|blast[- ]?radius\b|что (?:еще )?(?:может сломаться|заденет|затронет)|радиус (?:изменений|поражения)|оцен\w* влияние (?:прав|измен)",
    ),
    (
        "in-your-own-words",
        r"(?:скажи|перескажи|повтори|объясни).{0,35}своими словами|как ты (?:меня |это )?понял|in your own words\b",
    ),
    (
        "recall",
        r"\bрикол\w*|\bрекол\w*|\brecall\b|вспомни.{0,48}(?:вчера|недел|прошл|делал|обсужд|проект)|восстанови контекст|restore context\b",
    ),
    (
        "ketchup",
        r"кетчуп\w*|\bketchup\b|введи (?:меня )?в курс дела|что (?:я пропустил|изменилось пока|сделано за это время)|что у нас по статусу|catch me up\b",
    ),
    (
        "teach",
        r"научи меня|объясни (?:мне )?(?:с нуля|как новичку|простыми словами|на пальцах)|разжуй|teach me\b|explain.{0,24}(?:from scratch|like i.?m a beginner|in simple terms)",
    ),
    (
        "unslop",
        r"анслоп\w*|\bunslop\w*|убери (?:из текста )?(?:воду|канцелярит|нейросет)|сделай текст (?:живым|человеч)|очеловечь|humanize (?:this |the )?text\b",
    ),
    (
        "technical-writing",
        r"(?:напиши|обнови|составь|подготовь).{0,25}(?:документац|инструкцию|readme|ридми|руководство)|(?:write|update|draft) (?:the )?(?:documentation|readme|guide)\b",
    ),
    (
        "tdd",
        r"(?:через|по|via|using) (?:tdd|тдд)\b|начни с (?:падающего )?теста|напиши (?:сначала )?(?:регрессионный|падающий) тест|start with a failing test\b",
    ),
    (
        "architect",
        r"архитект\b|\barchitect\b|продум\w*.{0,22}архитектур|спроектируй (?:архитектур|систем|решен|сервис)|предложи архитектур",
    ),
];

static SHORT_ACK_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^(?:да|нет|ладно|окей|ок|все ок|все хорошо|спасибо|понял|понятно|привет|отлично|давай|хорошо|продолжай|супер|ага|угу|отмени|отменить|плюсик|какой|что|yes|no|yep|nope|ok|okay|all right|alright|sure|fine|great|cool|thanks|thank you|got it|understood|sounds good|go ahead|continue|cancel|what|huh|plus|[\W_])+$",
    )
    .expect("short ack regex")
});
static NO_SKILL_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"(?:^[/$@]|<\||```|ничего не делай|не надо делать|без (?:скилл|pstack)|не используй (?:скилл|pstack)|\b(?:without (?:a |any )?skill|no skill|don'?t use (?:a |any )?skill|do nothing)\b)"#,
    )
    .expect("no skill regex")
});
static NO_REVIEW_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(?:не (?:делай|проводи) (?:ревью|review|анализ)|не (?:проверяй|смотри) (?:pr|pull request|пулл?[- ]?реквест)|(?:don'?t|do not) (?:do a |run a )?(?:review|code review|audit)|no review)\b",
    )
    .expect("no review regex")
});
static SKIP_META_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(?:не (?:нужно |надо )?|ничего не |без )(?:переформулир|переосмысл|улучш|перепис|перепиш|делай рефрейм)|\b(?:don'?t|do not|no need to) (?:reframe|rewrite|sharpen|rephrase)\b",
    )
    .expect("skip meta regex")
});
static READONLY_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)(?:без (?:изменений|правок|реализации|кода)|(?:только|просто|сначала) (?:изучи|посмотри|объясни|проверь|анализ|план|скажи|подскажи|покажи|найди|разберись)|(?:не|ничего не|пока не) (?:меняй|правь|вноси|трогай|реализуй|пиши код|исправляй)|код (?:пока )?не (?:трогай|меняй|правь)|\b(?:don'?t|do not) (?:edit|change|modify|touch|implement|write code|make (?:any )?changes)\b|\bno (?:code )?changes\b|\bread[- ]?only\b|\bwithout (?:editing|changing|modifying|making (?:any )?changes)\b|\b(?:just|only) (?:investigate|explain|check|analyze|inspect|look|read|show|find|plan|review|study)\b)",
    )
    .expect("readonly regex")
});
static EXPLICIT_PR_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^(?:пожалуйста[, ]+|давай[, ]+|please[, ]+)*(?:посмотри|проверь|отревьюй|сделай|проведи|разнеси|review|audit|check)?\s*(?:ревью|review|code review)?\b.{0,65}\b(?:pr|pull request\w*|пулл?[- ]?реквест\w*|пиар)\b",
    )
    .expect("explicit pr regex")
});
static PR_ACTION_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"\b(?:смержи|влей|исправь|почини|задеплой|внеси|merge|fix|deploy|create|open|открой|создай)\b",
    )
    .expect("pr action regex")
});
static REFRAME_GUARD_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\bбез профессиональн\w* термин").expect("reframe guard regex"));
static SHARPEN_CODE_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?:prompt_gen|системн\w* (?:промп?т|prompt)|system prompt|\.\w{2,4}\b|в коде|в файле|in code|in the file)",
    )
    .expect("sharpen code regex")
});
static SKIP_CMD_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?:^[/$@]|без (?:скилл|pstack)|не используй (?:скилл|pstack))")
        .expect("skip command regex")
});
static LEADING_SEP_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[\s,:;—–-]+").expect("leading sep regex"));
static TRIGGER_LEAD_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^[\s,]*(?:давай|включи|запусти|через|по|используй)?[\s,]*$")
        .expect("trigger lead regex")
});
static STRIP_TRIGGER_ROUTES: &[&str] = &[
    "poteto-mode",
    "interrogate",
    "reflect",
    "reframe",
    "sharpen",
    "swarm",
    "arena",
    "figure-it-out",
    "automate-me",
    "recall",
    "ketchup",
    "unslop",
    "tdd",
    "architect",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RouteResult {
    pub route: String,
    #[serde(rename = "mode")]
    pub mode: String,
    pub confidence: f64,
}

impl RouteResult {
    pub fn none() -> Self {
        Self {
            route: String::new(),
            mode: "none".into(),
            confidence: 0.0,
        }
    }

    pub fn new(route: &str, mode: &str, confidence: f64) -> Self {
        if route.is_empty() {
            Self {
                route: String::new(),
                mode: "none".into(),
                confidence,
            }
        } else {
            Self {
                route: route.to_string(),
                mode: mode.to_string(),
                confidence,
            }
        }
    }

    pub fn explicit(route: &str, confidence: f64) -> Self {
        Self::new(route, "explicit", confidence)
    }
}

/// Normalize a legacy string or structured JSON dict into `{route, mode, confidence}`.
pub fn normalize_route_result(value: &serde_json::Value) -> RouteResult {
    match value {
        serde_json::Value::Object(object) => {
            let route = object
                .get("route")
                .and_then(|value| {
                    value.as_str().map(str::to_string).or_else(|| {
                        if value.is_null() {
                            Some(String::new())
                        } else {
                            None
                        }
                    })
                })
                .unwrap_or_default()
                .trim()
                .to_string();
            let mode = object
                .get("mode")
                .and_then(|value| value.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if route.is_empty() {
                        "none".into()
                    } else {
                        "implicit".into()
                    }
                });
            let confidence = match object.get("confidence") {
                Some(serde_json::Value::Number(number)) => number.as_f64().unwrap_or(0.0),
                Some(serde_json::Value::String(text)) => text.parse().unwrap_or(0.0),
                _ => {
                    if route.is_empty() {
                        0.0
                    } else {
                        1.0
                    }
                }
            };
            RouteResult {
                route: route.clone(),
                mode: if route.is_empty() {
                    "none".into()
                } else {
                    mode
                },
                confidence,
            }
        }
        serde_json::Value::String(text) => normalize_route_str(text),
        serde_json::Value::Null => RouteResult::none(),
        other => normalize_route_str(&other.to_string()),
    }
}

pub fn normalize_route_str(text: &str) -> RouteResult {
    let route = text.trim().to_string();
    RouteResult {
        mode: if route.is_empty() {
            "none".into()
        } else {
            "implicit".into()
        },
        confidence: if route.is_empty() { 0.0 } else { 1.0 },
        route,
    }
}

pub fn readonly(text: &str) -> bool {
    let normalized = text
        .to_lowercase()
        .chars()
        .map(|ch| if ch == 'ё' { 'е' } else { ch })
        .collect::<String>();
    READONLY_RE.is_match(&normalized)
}

fn both(text: &str, original: &str) -> Vec<String> {
    let mut parts = Vec::new();
    for part in [original, text] {
        if !part.trim().is_empty() {
            parts.push(
                part.trim()
                    .to_lowercase()
                    .chars()
                    .map(|ch| if ch == 'ё' { 'е' } else { ch })
                    .collect(),
            );
        }
    }
    parts
}

fn any_readonly(text: &str, original: &str) -> bool {
    both(text, original).iter().any(|part| readonly(part))
}

/// Fast deterministic check across both original RU and translated EN.
pub fn quick_detailed(text: &str, original: &str) -> Option<RouteResult> {
    if text.is_empty() || text.chars().count() > 1800 || original.chars().count() > 1800 {
        return Some(RouteResult {
            route: String::new(),
            mode: "none".into(),
            confidence: 1.0,
        });
    }
    let candidates = both(text, original);
    if candidates.is_empty() {
        return Some(RouteResult {
            route: String::new(),
            mode: "none".into(),
            confidence: 1.0,
        });
    }
    if candidates
        .iter()
        .any(|candidate| NO_SKILL_RE.is_match(candidate))
    {
        return Some(RouteResult {
            route: String::new(),
            mode: "none".into(),
            confidence: 1.0,
        });
    }
    if candidates
        .iter()
        .all(|candidate| SHORT_ACK_RE.is_match(candidate))
    {
        return Some(RouteResult {
            route: String::new(),
            mode: "none".into(),
            confidence: 1.0,
        });
    }
    if candidates
        .iter()
        .any(|candidate| NO_REVIEW_RE.is_match(candidate))
    {
        return Some(RouteResult {
            route: String::new(),
            mode: "none".into(),
            confidence: 1.0,
        });
    }

    let skip_meta = candidates
        .iter()
        .any(|candidate| SKIP_META_RE.is_match(candidate));
    let is_ro = any_readonly(text, original);

    if !skip_meta {
        for (skill, pattern) in DIRECT {
            let Ok(regex) = Regex::new(&format!(r"\b(?:{pattern})")) else {
                continue;
            };
            if candidates.iter().any(|candidate| regex.is_match(candidate)) {
                if (*skill == "technical-writing" || *skill == "tdd" || *skill == "poteto-mode")
                    && is_ro
                {
                    return Some(RouteResult {
                        route: String::new(),
                        mode: "none".into(),
                        confidence: 1.0,
                    });
                }
                if *skill == "reframe"
                    && candidates
                        .iter()
                        .any(|candidate| REFRAME_GUARD_RE.is_match(candidate))
                {
                    continue;
                }
                if *skill == "sharpen"
                    && candidates
                        .iter()
                        .any(|candidate| SHARPEN_CODE_RE.is_match(candidate))
                {
                    continue;
                }
                return Some(RouteResult::explicit(skill, 1.0));
            }
        }
    }

    for candidate in &candidates {
        if EXPLICIT_PR_RE.is_match(candidate) && !PR_ACTION_RE.is_match(candidate) {
            return Some(RouteResult::new("interrogate", "implicit", 0.88));
        }
    }

    None
}

pub fn quick(text: &str, original: &str) -> Option<String> {
    quick_detailed(text, original).map(|result| result.route)
}

/// Parse JSON or legacy single-digit LLM route output with confidence & safety guards.
pub fn parse_llm_route(raw: &str, text: &str, original: &str, min_confidence: f64) -> RouteResult {
    if raw.is_empty() {
        return RouteResult::none();
    }
    let mut value = raw.trim().to_string();
    if value.starts_with("```") {
        let lines: Vec<&str> = value.lines().collect();
        if lines.len() >= 3 {
            value = lines[1..lines.len() - 1].join("\n").trim().to_string();
        }
    }

    let mut route = String::new();
    let mut confidence = 0.0;
    let start = value.find('{');
    let end = value.rfind('}');
    if let (Some(start), Some(end)) = (start, end) {
        if end > start {
            match serde_json::from_str::<serde_json::Value>(&value[start..=end]) {
                Ok(serde_json::Value::Object(object)) => {
                    let candidate = object
                        .get("route")
                        .map(|value| match value {
                            serde_json::Value::String(text) => text.clone(),
                            serde_json::Value::Null => String::new(),
                            other => other.to_string(),
                        })
                        .unwrap_or_default()
                        .trim()
                        .to_lowercase();
                    if VALID_LLM_ROUTES.contains(&candidate.as_str()) {
                        route = candidate;
                    }
                    confidence = match object.get("confidence") {
                        Some(serde_json::Value::Number(number)) => number.as_f64().unwrap_or(0.0),
                        Some(serde_json::Value::String(text)) => text.parse().unwrap_or(0.0),
                        _ => 0.0,
                    };
                }
                _ => {
                    route.clear();
                    confidence = 0.0;
                }
            }
        }
    } else {
        let trimmed = value.trim();
        if trimmed.chars().count() == 1 {
            let ch = trimmed.chars().next().unwrap_or('\0');
            if ('0'..='7').contains(&ch) && ch != '0' {
                if let Some(index) = ch.to_digit(10) {
                    route = ROUTES[index as usize].to_string();
                    confidence = 0.85;
                }
            }
        }
    }

    if route.is_empty() || !confidence.is_finite() || confidence < min_confidence {
        return RouteResult {
            route: String::new(),
            mode: "none".into(),
            confidence,
        };
    }
    if route == "poteto-mode" && any_readonly(text, original) {
        return RouteResult::none();
    }
    if (route == "sharpen" || route == "reframe")
        && both(text, original)
            .iter()
            .any(|candidate| SKIP_META_RE.is_match(candidate))
    {
        return RouteResult::none();
    }
    if route == "interrogate"
        && both(text, original)
            .iter()
            .any(|candidate| NO_REVIEW_RE.is_match(candidate))
    {
        return RouteResult::none();
    }
    RouteResult {
        route,
        mode: "implicit".into(),
        confidence: (confidence * 1000.0).round() / 1000.0,
    }
}

/// Detect an explicit PStack trigger at the start of a dictation.
pub fn detect_direct_pstack(text: &str) -> (String, String) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (String::new(), trimmed.to_string());
    }
    let lower = trimmed
        .to_lowercase()
        .chars()
        .map(|ch| if ch == 'ё' { 'е' } else { ch })
        .collect::<String>();
    if SKIP_CMD_RE.is_match(&lower)
        || NO_SKILL_RE.is_match(&lower)
        || NO_REVIEW_RE.is_match(&lower)
        || SKIP_META_RE.is_match(&lower)
    {
        return (String::new(), trimmed.to_string());
    }
    let is_ro = readonly(&lower);
    for (route, pattern) in DIRECT {
        let Ok(regex) = Regex::new(&format!(r"\b(?:{pattern})")) else {
            continue;
        };
        let Some(found) = regex.find(&lower) else {
            continue;
        };
        // Only treat a direct trigger at the beginning of the dictation (or
        // after an allowed leading trigger phrase) as a slash-command route.
        let prefix = &lower[..found.start()];
        if !prefix.is_empty() && !TRIGGER_LEAD_RE.is_match(prefix) {
            continue;
        }
        if (*route == "poteto-mode" || *route == "technical-writing" || *route == "tdd") && is_ro {
            return (String::new(), trimmed.to_string());
        }
        if *route == "reframe" && REFRAME_GUARD_RE.is_match(&lower) {
            continue;
        }
        if *route == "sharpen" && SHARPEN_CODE_RE.is_match(&lower) {
            continue;
        }
        let mut rest = trimmed.to_string();
        if STRIP_TRIGGER_ROUTES.contains(route) {
            let after = &trimmed[found.end()..];
            let candidate = LEADING_SEP_RE.replace(after, "").trim().to_string();
            if !candidate.is_empty() || lower.split_whitespace().count() <= 3 {
                rest = candidate;
            }
        }
        return ((*route).to_string(), rest);
    }
    (String::new(), trimmed.to_string())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    bool::from(left.ct_eq(right))
}

fn random_hex(bytes: usize) -> Option<String> {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).ok()?;
    Some(buffer.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Debug)]
struct HandoffEventInner {
    value: Option<Option<RouteResult>>,
    finished: bool,
}

pub struct HandoffEvent {
    inner: Mutex<HandoffEventInner>,
    cond: Condvar,
    notify: tokio::sync::Notify,
}

impl HandoffEvent {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HandoffEventInner {
                value: None,
                finished: false,
            }),
            cond: Condvar::new(),
            notify: tokio::sync::Notify::new(),
        }
    }

    pub fn set(&self, value: Option<RouteResult>) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.value = Some(value);
        inner.finished = true;
        drop(inner);
        self.cond.notify_all();
        self.notify.notify_waiters();
    }

    pub async fn wait_async(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let inner = self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if inner.finished {
                    return true;
                }
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self
                    .inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .finished;
            }
        }
    }

    pub fn wait(&self, timeout: Duration) -> bool {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if inner.finished {
            return true;
        }
        let deadline = Instant::now() + timeout;
        while !inner.finished {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (guard, result) = self
                .cond
                .wait_timeout(inner, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            inner = guard;
            if result.timed_out() && !inner.finished {
                return false;
            }
        }
        true
    }

    pub fn value(&self) -> Option<Option<RouteResult>> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .value
            .clone()
    }
}

struct RecentHandoff {
    at: Instant,
    digest: String,
    text: String,
    nonce: String,
    original: String,
}

struct HandoffState {
    ticket_path: Option<PathBuf>,
    recent: Option<RecentHandoff>,
    preroute_digest: Option<String>,
    preroute_event: Option<Arc<HandoffEvent>>,
    preroute_value: Option<Option<RouteResult>>,
}

pub struct Registration {
    pub digest: String,
    pub text: String,
    pub original: String,
    pub event: Arc<HandoffEvent>,
}

pub struct TakeOutcome {
    pub nonce_matched: bool,
    pub text: Option<String>,
    pub original: String,
    pub event: Option<Arc<HandoffEvent>>,
    pub value: Option<Option<RouteResult>>,
}

/// One-use handoff from Handy to an optional desktop composer. No disk history.
pub struct RouteHandoff {
    state: Mutex<HandoffState>,
}

impl RouteHandoff {
    pub fn new(ticket_path: Option<PathBuf>) -> Self {
        Self {
            state: Mutex::new(HandoffState {
                ticket_path,
                recent: None,
                preroute_digest: None,
                preroute_event: None,
                preroute_value: None,
            }),
        }
    }

    pub fn ticket_path(&self) -> Option<PathBuf> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .ticket_path
            .clone()
    }

    pub fn session_path(&self) -> Option<PathBuf> {
        self.ticket_path().and_then(|path| {
            path.parent()
                .map(|parent| parent.join("handy-session.json"))
        })
    }

    pub fn clear_ticket(&self) {
        if let Some(path) = self.ticket_path() {
            let _ = std::fs::remove_file(path);
        }
    }

    fn expire_locked(state: &mut HandoffState) {
        if let Some(recent) = &state.recent {
            if recent.at.elapsed() > Duration::from_secs(10) {
                state.recent = None;
                state.preroute_digest = None;
                if let Some(event) = state.preroute_event.take() {
                    event.set(None);
                }
                state.preroute_value = None;
                if let Some(path) = &state.ticket_path {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }

    pub fn expire(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::expire_locked(&mut state);
    }

    pub fn register(&self, text: &str, original: Option<&str>) -> Option<Registration> {
        let text = text.trim().to_string();
        if text.is_empty() {
            return None;
        }
        let original = original.unwrap_or("").trim().to_string();
        let nonce = random_hex(32)?;
        let digest = sha256_hex(&text);
        let event = Arc::new(HandoffEvent::new());
        let ticket_path = self.ticket_path();
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(previous) = state.preroute_event.take() {
            previous.set(None);
        }
        state.recent = Some(RecentHandoff {
            at: Instant::now(),
            digest: digest.clone(),
            text: text.clone(),
            nonce: nonce.clone(),
            original: original.clone(),
        });
        state.preroute_digest = Some(digest.clone());
        state.preroute_event = Some(event.clone());
        state.preroute_value = None;
        if let Some(path) = ticket_path {
            if path.parent().is_some_and(|parent| parent.exists()) {
                write_ticket_file(&path, &nonce);
            }
        }
        Some(Registration {
            digest,
            text,
            original,
            event,
        })
    }

    pub fn finish_preroute(
        &self,
        digest: &str,
        event: Option<&Arc<HandoffEvent>>,
        value: Option<RouteResult>,
    ) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.preroute_digest.as_deref() == Some(digest) {
            let matches_event = match (event, state.preroute_event.as_ref()) {
                (Some(given), Some(current)) => Arc::ptr_eq(given, current),
                (None, _) => true,
                _ => false,
            };
            if matches_event {
                state.preroute_value = Some(value.clone());
            }
        }
        drop(state);
        if let Some(event) = event {
            event.set(value);
        }
    }

    pub fn read_preroute(
        &self,
        digest: &str,
        event: Option<&Arc<HandoffEvent>>,
        value: Option<Option<RouteResult>>,
    ) -> Option<RouteResult> {
        if let Some(Some(route)) = value {
            return Some(route);
        }
        if let Some(event) = event {
            if event.wait(Duration::from_millis(1500)) {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.preroute_digest.as_deref() == Some(digest) {
                    return state.preroute_value.clone().flatten();
                }
            }
        }
        None
    }

    pub async fn read_preroute_async(
        &self,
        digest: &str,
        event: Option<&Arc<HandoffEvent>>,
        value: Option<Option<RouteResult>>,
    ) -> Option<RouteResult> {
        if let Some(Some(route)) = value {
            return Some(route);
        }
        if let Some(event) = event {
            if event.wait_async(Duration::from_millis(1500)).await {
                let state = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if state.preroute_digest.as_deref() == Some(digest) {
                    return state.preroute_value.clone().flatten();
                }
            }
        }
        None
    }

    /// Atomically verify the one-use ticket and consume the matching handoff.
    pub fn take_with_ticket_full(&self, ticket_bytes: &[u8], digest_hex: &str) -> TakeOutcome {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::expire_locked(&mut state);
        let Some(recent) = state.recent.as_ref() else {
            return TakeOutcome {
                nonce_matched: false,
                text: None,
                original: String::new(),
                event: None,
                value: None,
            };
        };
        if !constant_time_eq(recent.nonce.as_bytes(), ticket_bytes) {
            return TakeOutcome {
                nonce_matched: false,
                text: None,
                original: String::new(),
                event: None,
                value: None,
            };
        }
        if !constant_time_eq(recent.digest.as_bytes(), digest_hex.as_bytes()) {
            return TakeOutcome {
                nonce_matched: true,
                text: None,
                original: String::new(),
                event: None,
                value: None,
            };
        }
        let recent = state.recent.take().expect("checked recent");
        let event = if state.preroute_digest.as_deref() == Some(digest_hex) {
            state.preroute_event.clone()
        } else {
            None
        };
        let value = if state.preroute_digest.as_deref() == Some(digest_hex) {
            state.preroute_value.clone()
        } else {
            None
        };
        if let Some(path) = &state.ticket_path {
            let _ = std::fs::remove_file(path);
        }
        TakeOutcome {
            nonce_matched: true,
            text: Some(recent.text),
            original: recent.original,
            event,
            value,
        }
    }
}

/// Resolve `handy-ticket.json` from `HANDY_TICKET_DIR` or config `ticket_dir`.
pub fn resolve_ticket_path(configured_dir: Option<&str>) -> Option<PathBuf> {
    let from_env = std::env::var("HANDY_TICKET_DIR")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let dir = from_env.or_else(|| {
        configured_dir
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })?;
    Some(crate::editor::context::expand_tilde(&dir).join("handy-ticket.json"))
}

fn write_ticket_file(path: &Path, nonce: &str) {
    let Some(parent) = path.parent() else {
        return;
    };
    let until = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64 + 10_000)
        .unwrap_or(10_000);
    let payload = serde_json::json!({ "nonce": nonce, "until": until });
    let Ok(mut file) = tempfile::NamedTempFile::new_in(parent) else {
        return;
    };
    if serde_json::to_writer(&mut file, &payload).is_err() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_route_explicit_and_strips_trigger() {
        let result = quick_detailed("сделай poteto mode проверь сборку", "").unwrap();
        assert_eq!(result.route, "poteto-mode");
        assert_eq!(result.mode, "explicit");
        assert_eq!(result.confidence, 1.0);
        let (route, rest) = detect_direct_pstack("через poteto-mode проверь сборку");
        assert_eq!(route, "poteto-mode");
        assert_eq!(rest, "проверь сборку");
    }

    #[test]
    fn readonly_guards_block_readonly_skills_and_llm_poteto() {
        let readonly_tdd = quick_detailed("через tdd, только посмотри логи", "").unwrap();
        assert_eq!(readonly_tdd.route, "");
        assert_eq!(readonly_tdd.mode, "none");
        let analyzed = parse_llm_route(
            r#"{"route":"poteto-mode","confidence":0.95}"#,
            "Don't edit anything, just explain",
            "",
            ROUTE_MIN_CONFIDENCE,
        );
        assert_eq!(analyzed.route, "");
        assert!(analyzed.confidence < ROUTE_MIN_CONFIDENCE);
    }

    #[test]
    fn confidence_threshold_is_point_eight() {
        let below = parse_llm_route(
            r#"{"route":"why","confidence":0.79}"#,
            "почему падает",
            "",
            ROUTE_MIN_CONFIDENCE,
        );
        assert_eq!(below.route, "");
        assert_eq!(below.mode, "none");
        let at = parse_llm_route(
            r#"{"route":"why","confidence":0.80}"#,
            "почему падает",
            "",
            ROUTE_MIN_CONFIDENCE,
        );
        assert_eq!(at.route, "why");
        assert_eq!(at.mode, "implicit");
        assert_eq!(at.confidence, 0.8);
    }

    #[test]
    fn legacy_digit_routes_parse_with_confidence() {
        let result = parse_llm_route("2", "почему падает тест", "", ROUTE_MIN_CONFIDENCE);
        assert_eq!(result.route, "why");
        assert!((result.confidence - 0.85).abs() < 1e-9);
        let zero = parse_llm_route("0", "привет", "", ROUTE_MIN_CONFIDENCE);
        assert_eq!(zero.route, "");
    }

    #[test]
    fn follow_up_mid_thread_is_explicit_only() {
        // The HTTP layer drops non-explicit modes for `?follow_up=1`.
        let explicit = quick_detailed("сделай poteto mode", "").unwrap();
        assert_eq!(explicit.mode, "explicit");
        let implicit = RouteResult::new("interrogate", "implicit", 0.88);
        let dropped = if implicit.mode != "explicit" {
            RouteResult::none()
        } else {
            implicit
        };
        assert_eq!(dropped.route, "");
        assert_eq!(dropped.mode, "none");
        assert_eq!(dropped.confidence, 0.0);
    }

    #[test]
    fn negation_guards_skip_meta_and_no_review() {
        assert!(quick_detailed("не нужно переформулировать, просто ответь", "").is_none());
        let parsed = parse_llm_route(
            r#"{"route":"sharpen","confidence":0.9}"#,
            "не надо улучшать этот запрос",
            "",
            ROUTE_MIN_CONFIDENCE,
        );
        assert_eq!(parsed.route, "");
        let review_skip = quick_detailed("не делай ревью PR", "").unwrap();
        assert_eq!(review_skip.route, "");
    }

    #[test]
    fn ticket_handoff_is_one_use_and_constant_time_checked() {
        let dir = tempfile::tempdir().unwrap();
        let handoff = RouteHandoff::new(Some(dir.path().join("handy-ticket.json")));
        let reg = handoff
            .register("Проверь логи", Some("Проверь логи"))
            .unwrap();
        let ticket: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("handy-ticket.json")).unwrap(),
        )
        .unwrap();
        let nonce = ticket["nonce"].as_str().unwrap();
        assert_eq!(nonce.len(), 64);
        assert!(ticket["until"].as_u64().unwrap() > 0);

        let wrong = handoff.take_with_ticket_full(b"0".repeat(64).as_slice(), &reg.digest);
        assert!(!wrong.nonce_matched);
        let mismatch_digest = handoff.take_with_ticket_full(nonce.as_bytes(), &"0".repeat(64));
        assert!(mismatch_digest.nonce_matched);
        assert!(mismatch_digest.text.is_none());

        let ok = handoff.take_with_ticket_full(nonce.as_bytes(), &reg.digest);
        assert!(ok.nonce_matched);
        assert_eq!(ok.text.as_deref(), Some("Проверь логи"));
        assert_eq!(ok.original, "Проверь логи");

        let replay = handoff.take_with_ticket_full(nonce.as_bytes(), &reg.digest);
        assert!(!replay.nonce_matched);
        assert!(!dir.path().join("handy-ticket.json").exists());
    }

    #[test]
    fn preroute_transfers_value_to_route_reader() {
        let handoff = RouteHandoff::new(None);
        let reg = handoff.register("сделай poteto mode", None).unwrap();
        let value = RouteResult::explicit("poteto-mode", 1.321);
        handoff.finish_preroute(&reg.digest, Some(&reg.event), Some(value.clone()));
        let read = handoff
            .read_preroute(&reg.digest, Some(&reg.event), None)
            .unwrap();
        assert_eq!(read.route, "poteto-mode");
        assert_eq!(read.confidence, 1.321);
    }

    #[test]
    fn direct_pstack_leaves_plain_text_untouched() {
        let (route, rest) = detect_direct_pstack("проверь логи");
        assert_eq!(route, "");
        assert_eq!(rest, "проверь логи");
    }

    #[test]
    fn direct_pstack_applies_guards_and_anchor() {
        assert_eq!(detect_direct_pstack("don't reframe this").0, "");
        assert_eq!(detect_direct_pstack("не переосмысли это").0, "");
        assert_eq!(
            detect_direct_pstack("через tdd, только посмотри логи").0,
            ""
        );
        assert_eq!(detect_direct_pstack("I want to reframe this").0, "");
        assert_eq!(detect_direct_pstack("reframe this").0, "reframe");
        let readonly_poteto = quick_detailed("сделай poteto mode, только посмотри логи", "");
        assert!(readonly_poteto.is_some());
        assert_eq!(readonly_poteto.unwrap().route, "");
    }

    #[test]
    fn parse_rejects_non_finite_confidence_and_malformed_digits() {
        for raw in [
            r#"{"route":"why","confidence":"NaN"}"#,
            r#"{"route":"why","confidence":"inf"}"#,
            r#"{"route":"why","confidence":"-inf"}"#,
        ] {
            let parsed = parse_llm_route(raw, "почему падает тест", "", ROUTE_MIN_CONFIDENCE);
            assert_eq!(parsed.route, "", "raw={raw}");
            assert_eq!(parsed.mode, "none");
        }
        for raw in ["I think 2 is best", "2.", "route=2", "9"] {
            let parsed = parse_llm_route(raw, "почему падает тест", "", ROUTE_MIN_CONFIDENCE);
            assert_eq!(parsed.route, "", "raw={raw}");
        }
        let strict = parse_llm_route("  2 ", "почему падает тест", "", ROUTE_MIN_CONFIDENCE);
        assert_eq!(strict.route, "why");
    }
}
