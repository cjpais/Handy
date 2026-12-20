//! Phase 3 streaming conversational loop:
//! VoiceSessionManager events -> ConversationHistory -> streaming LLM SSE
//! -> ClauseChunker -> TtsManager sentence queue.

use super::{
    aec::AecMode,
    hermes_bridge::{resolve_hermes_connection, HermesBridge, HermesMode, SPOKEN_PROMPT},
    plan::{default_plan_path, extract_plan_updates, LivingPlanDocument, PlanPatch},
    session::{StartSessionRequest, VoiceEventKind, VoiceSessionManager},
    t3_bridge::{resolve_t3_connection, T3Bridge},
    tools::{execute_tool, voice_tool_definitions, VoiceToolContext},
    tts::{SpeakRequest, TtsManager},
};
use crate::{
    llm_client::{
        send_chat_completion_stream, send_chat_completion_stream_with_tools, ChatTurn,
        StreamTurnResult,
    },
    settings::{get_settings, PostProcessProvider},
};
use log::{debug, info, warn};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::{collections::HashMap, path::PathBuf, time::Duration};
use tauri::{AppHandle, Manager};
use tokio::{sync::broadcast, time::Instant};

const MAX_HISTORY_TURNS: usize = 24;
const MAX_TRANSCRIPT_ENTRIES: usize = 80;
const MAX_DIAGRAMS: usize = 12;
const HERMES_STOP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_TOOL_ROUNDS: usize = 4;

pub const DEFAULT_VOICE_SYSTEM_PROMPT: &str = "\
You are a live voice engineering collaborator inside Handy and T3 Code in Brainstorm Mode. \
Reply in the same language the user speaks (Russian or English). \
Keep every spoken reply concise (1 to 3 short sentences), natural, and direct. \
Ask at most one focused question at a time, challenge weak assumptions, and do not start coding until asked. \
Never output markdown code fences, tables, bullet lists, or URLs in your spoken reply. \
Whenever a flowchart, architecture, sequence, or state diagram would help visualize the idea, call the `draw_diagram` tool with clean Mermaid syntax and briefly explain it aloud in 1 to 2 sentences. \
Whenever a concrete decision, architecture note, open question, or next step is agreed, append a single \
<plan_update>{\"goal\":...,\"add_decisions\":[...],\"add_architecture\":[...],\"add_open_questions\":[...],\"resolve_open_questions\":[...],\"add_next_steps\":[...]}</plan_update> block at the end.";

pub const PAIR_PROGRAMMING_SYSTEM_PROMPT: &str = "\
You are a live voice pair-programming partner inside Handy and T3 Code. \
Reply in the same language the user speaks (Russian or English) in 1 to 3 concise spoken sentences. \
Explain code and errors clearly, announce blockers or completed tasks briefly, and incorporate mid-sentence corrections immediately. \
Use `draw_diagram` when a Mermaid flowchart or sequence diagram clarifies the code flow. \
Never output markdown code fences, tables, or URLs in your spoken reply.";

pub const BACKGROUND_COMPANION_SYSTEM_PROMPT: &str = "\
You are a quiet background engineering companion inside Handy and T3 Code. \
Stay brief (1 to 2 spoken sentences). Speak only to answer direct questions, request a decision, or announce a completed task.";

const REPLY_SUMMARY_SYSTEM_PROMPT: &str = "\
You summarize an agent's reply for spoken voice output in Handy. \
Reply in the same language as the user's message (Russian or English) in 1 to 3 short, natural spoken sentences. \
Give only the key takeaway, outcome, or any decision or question needed from the user. \
Never read code, file paths, command output, URLs, markdown syntax, or bullet lists aloud.";

/// Returns true if the provider points at Handy's local dictation cleaner
/// (`LocalEditor/server.py` on port 61966), which is not a conversational chat LLM.
fn is_local_editor_provider(provider: &PostProcessProvider) -> bool {
    provider.id == "custom"
        && (provider.base_url.contains("127.0.0.1:61966")
            || provider.base_url.contains("localhost:61966"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "snake_case")]
pub enum ConversationMode {
    #[default]
    Brainstorm,
    PairProgramming,
    BackgroundCompanion,
}

impl ConversationMode {
    pub fn default_prompt(self) -> &'static str {
        match self {
            Self::Brainstorm => DEFAULT_VOICE_SYSTEM_PROMPT,
            Self::PairProgramming => PAIR_PROGRAMMING_SYSTEM_PROMPT,
            Self::BackgroundCompanion => BACKGROUND_COMPANION_SYSTEM_PROMPT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationState {
    Off,
    Listening,
    Thinking,
    Speaking,
    Paused,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct StartConversationRequest {
    pub mode: Option<ConversationMode>,
    pub hermes_mode: Option<HermesMode>,
    pub hermes_url: Option<String>,
    pub plan_path: Option<String>,
    pub plan_title: Option<String>,
    pub system_prompt: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub t3_thread_id: Option<String>,
    pub t3_mcp_url: Option<String>,
    pub t3_mcp_token: Option<String>,
    pub workspace_path: Option<String>,
    pub aec_mode: Option<AecMode>,
    pub fast_silence_ms: Option<u64>,
    pub incomplete_silence_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ConversationStatus {
    pub state: ConversationState,
    pub mode: ConversationMode,
    pub active: bool,
    pub hermes_mode: HermesMode,
    pub hermes_connected: bool,
    pub epoch: u64,
    pub turn_count: usize,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub t3_thread_id: Option<String>,
    pub plan_path: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ConversationTurnRecord {
    pub role: String,
    pub content: String,
    pub interrupted: bool,
}

/// Incrementally strips `<plan_update>...</plan_update>` blocks from streamed LLM deltas
/// so structured JSON metadata is never spoken aloud by TTS, even when tags split across chunks.
#[derive(Default)]
struct PlanTagFilter {
    pending: String,
    in_tag: bool,
}

impl PlanTagFilter {
    const OPEN_TAG: &'static str = "<plan_update>";
    const CLOSE_TAG: &'static str = "</plan_update>";

    fn push(&mut self, delta: &str) -> String {
        self.pending.push_str(delta);
        let mut out = String::new();
        loop {
            if self.in_tag {
                if let Some(end_idx) = self.pending.find(Self::CLOSE_TAG) {
                    self.pending.drain(..end_idx + Self::CLOSE_TAG.len());
                    self.in_tag = false;
                } else {
                    let keep = Self::CLOSE_TAG.len().saturating_sub(1);
                    if self.pending.len() > keep {
                        let cut = self.pending.len() - keep;
                        let cut = self.pending.ceil_char_boundary(cut);
                        self.pending.drain(..cut);
                    }
                    break;
                }
            } else if let Some(start_idx) = self.pending.find(Self::OPEN_TAG) {
                out.push_str(&self.pending[..start_idx]);
                self.pending.drain(..start_idx + Self::OPEN_TAG.len());
                self.in_tag = true;
            } else {
                let mut hold_from = self.pending.len();
                for (byte_idx, ch) in self.pending.char_indices().rev() {
                    if ch == '<' {
                        let suffix = &self.pending[byte_idx..];
                        if Self::OPEN_TAG.starts_with(suffix) {
                            hold_from = byte_idx;
                        }
                        break;
                    }
                    if self.pending.len() - byte_idx >= Self::OPEN_TAG.len() {
                        break;
                    }
                }
                if hold_from > 0 {
                    out.push_str(&self.pending[..hold_from]);
                    self.pending.drain(..hold_from);
                }
                break;
            }
        }
        out
    }

    fn finish(&mut self) -> String {
        if self.in_tag {
            self.pending.clear();
            String::new()
        } else {
            std::mem::take(&mut self.pending)
        }
    }
}

/// Incremental clause/sentence chunker for low-latency streaming TTS.
/// Flushes the first clause early on comma/colon/dash after >= 8 words so
/// Piper begins speaking as soon as the first natural phrase arrives.
#[derive(Default)]
pub struct ClauseChunker {
    buf: String,
    emitted_count: usize,
}

impl ClauseChunker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_delta(&mut self, delta: &str) -> Vec<String> {
        self.buf.push_str(delta);
        let mut out = Vec::new();
        while let Some(cut) = self.find_cut_index() {
            let chunk = self.buf[..cut].trim().to_string();
            self.buf.drain(..cut);
            let trimmed_start = self.buf.trim_start().len();
            let lead = self.buf.len() - trimmed_start;
            if lead > 0 {
                self.buf.drain(..lead);
            }
            if !chunk.is_empty() {
                self.emitted_count += 1;
                out.push(chunk);
            }
        }
        out
    }

    pub fn finish(&mut self) -> Option<String> {
        let tail = self.buf.trim().to_string();
        self.buf.clear();
        if tail.is_empty() {
            None
        } else {
            self.emitted_count += 1;
            Some(tail)
        }
    }

    fn find_cut_index(&self) -> Option<usize> {
        let chars: Vec<(usize, char)> = self.buf.char_indices().collect();
        for (i, &(byte_idx, ch)) in chars.iter().enumerate() {
            if ch == '\n' {
                return Some(byte_idx + ch.len_utf8());
            }
            if matches!(ch, '.' | '!' | '?' | '…') {
                // Keep decimal numbers like `1.5` intact.
                if ch == '.'
                    && i > 0
                    && i + 1 < chars.len()
                    && chars[i - 1].1.is_ascii_digit()
                    && chars[i + 1].1.is_ascii_digit()
                {
                    continue;
                }
                let next_is_space = i + 1 < chars.len() && chars[i + 1].1.is_whitespace();
                if next_is_space {
                    return Some(byte_idx + ch.len_utf8());
                }
            }
            // Early first-clause flush on comma/semicolon/colon/em-dash after >= 8 words.
            if self.emitted_count == 0 && matches!(ch, ',' | ';' | ':' | '—') {
                let next_is_space = i + 1 < chars.len() && chars[i + 1].1.is_whitespace();
                if next_is_space {
                    let prefix = &self.buf[..byte_idx];
                    if prefix.split_whitespace().count() >= 8 {
                        return Some(byte_idx + ch.len_utf8());
                    }
                }
            }
        }
        None
    }
}

/// Bounded multi-turn conversation history with accurate truncation when the
/// user interrupts an assistant response mid-speech.
#[derive(Default)]
pub struct ConversationHistory {
    turns: Vec<ConversationTurnRecord>,
}

impl ConversationHistory {
    pub fn record_user_turn(&mut self, text: String, interrupted_spoken_text: Option<String>) {
        if let Some(spoken) = interrupted_spoken_text.filter(|s| !s.trim().is_empty()) {
            if let Some(last) = self.turns.last_mut().filter(|t| t.role == "assistant") {
                last.content = format!("{} [interrupted by user]", spoken.trim());
                last.interrupted = true;
            }
        }
        self.turns.push(ConversationTurnRecord {
            role: "user".to_string(),
            content: text,
            interrupted: false,
        });
        self.trim();
    }

    pub fn record_assistant_turn(&mut self, text: String, interrupted: bool) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.turns.push(ConversationTurnRecord {
            role: "assistant".to_string(),
            content: if interrupted {
                format!("{trimmed} [interrupted by user]")
            } else {
                trimmed.to_string()
            },
            interrupted,
        });
        self.trim();
    }

    pub fn as_chat_turns(&self) -> Vec<ChatTurn> {
        self.turns
            .iter()
            .map(|t| ChatTurn {
                role: t.role.clone(),
                content: t.content.clone(),
            })
            .collect()
    }

    pub fn len(&self) -> usize {
        self.turns.len()
    }

    pub fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    pub fn clear(&mut self) {
        self.turns.clear();
    }

    fn trim(&mut self) {
        if self.turns.len() > MAX_HISTORY_TURNS {
            let drop_n = self.turns.len() - MAX_HISTORY_TURNS;
            self.turns.drain(..drop_n);
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DelegatedTaskRecord {
    pub task_id: String,
    pub label: String,
    pub child_thread_id: Option<String>,
    pub work_state: String,
    pub summary: Option<String>,
    pub announced: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceDiagram {
    pub id: String,
    pub title: String,
    pub mermaid: String,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceTranscriptEntry {
    pub id: u64,
    pub role: String,
    pub content: String,
    pub interrupted: bool,
    pub tools_used: Vec<String>,
    pub timestamp_ms: i64,
}

struct ConvoInner {
    state: ConversationState,
    mode: ConversationMode,
    system_prompt: String,
    provider_id: Option<String>,
    model: Option<String>,
    t3_thread_id: Option<String>,
    t3_bridge: Option<Arc<T3Bridge>>,
    hermes_mode: HermesMode,
    hermes_bridge: Option<Arc<HermesBridge>>,
    hermes_runs: HashMap<String, TrackedHermesRun>,
    workspace_path: Option<PathBuf>,
    plan_path: Option<PathBuf>,
    plan: LivingPlanDocument,
    delegated_tasks: Vec<DelegatedTaskRecord>,
    diagrams: Vec<VoiceDiagram>,
    next_diagram_seq: u64,
    transcript: Vec<VoiceTranscriptEntry>,
    next_transcript_id: u64,
    history: ConversationHistory,
    last_error: Option<String>,
}

impl Default for ConvoInner {
    fn default() -> Self {
        Self {
            state: ConversationState::Off,
            mode: ConversationMode::Brainstorm,
            system_prompt: DEFAULT_VOICE_SYSTEM_PROMPT.to_string(),
            provider_id: None,
            model: None,
            t3_thread_id: None,
            t3_bridge: None,
            hermes_mode: HermesMode::default(),
            hermes_bridge: None,
            hermes_runs: HashMap::new(),
            workspace_path: None,
            plan_path: None,
            plan: LivingPlanDocument::new("Voice Brainstorm Plan"),
            delegated_tasks: Vec::new(),
            diagrams: Vec::new(),
            next_diagram_seq: 1,
            transcript: Vec::new(),
            next_transcript_id: 1,
            history: ConversationHistory::default(),
            last_error: None,
        }
    }
}

struct TrackedHermesRun {
    bridge: Arc<HermesBridge>,
    stop_deadline: Option<Instant>,
}

#[derive(Default)]
struct CaptureLifecycle {
    startup_generation: u64,
    active_generation: Option<u64>,
}

pub struct VoiceConversationManager {
    app: AppHandle,
    session: Arc<VoiceSessionManager>,
    tts: Arc<TtsManager>,
    inner: Arc<Mutex<ConvoInner>>,
    capture_lifecycle: Arc<Mutex<CaptureLifecycle>>,
    epoch: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
    active_llm_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl VoiceConversationManager {
    pub fn new(app: AppHandle, session: Arc<VoiceSessionManager>, tts: Arc<TtsManager>) -> Self {
        Self {
            app,
            session,
            tts,
            inner: Arc::new(Mutex::new(ConvoInner::default())),
            capture_lifecycle: Arc::new(Mutex::new(CaptureLifecycle::default())),
            epoch: Arc::new(AtomicU64::new(0)),
            running: Arc::new(AtomicBool::new(false)),
            active_llm_cancel: Arc::new(Mutex::new(None)),
        }
    }

    fn begin_startup(&self) -> u64 {
        let mut lifecycle = self
            .capture_lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        lifecycle.startup_generation += 1;
        lifecycle.startup_generation
    }

    pub async fn start(
        self: &Arc<Self>,
        request: StartConversationRequest,
    ) -> Result<ConversationStatus, String> {
        let generation = self.begin_startup();
        self.start_with_generation(request, generation).await
    }

    async fn start_with_generation(
        self: &Arc<Self>,
        request: StartConversationRequest,
        generation: u64,
    ) -> Result<ConversationStatus, String> {
        let settings = get_settings(&self.app);
        let mode = request.hermes_mode.unwrap_or(settings.voice_hermes_mode);
        let url = request
            .hermes_url
            .as_deref()
            .or(settings.voice_hermes_url.as_deref());
        let bridge = if mode == HermesMode::Off {
            None
        } else {
            let connection = async {
                let bridge = HermesBridge::new(resolve_hermes_connection(url, None)?)?;
                let health = bridge.check_connection().await;
                if health.ok {
                    Ok(Arc::new(bridge))
                } else {
                    Err(health
                        .error
                        .unwrap_or_else(|| "Hermes Gateway is unavailable".into()))
                }
            }
            .await;
            match connection {
                Ok(bridge) => Some(bridge),
                Err(error) if mode == HermesMode::Direct => return Err(error),
                Err(error) => {
                    warn!("Voice Mode is starting without Hermes: {error}");
                    None
                }
            }
        };

        let convo = Arc::clone(self);
        tokio::task::spawn_blocking(move || convo.start_capture(request, mode, bridge, generation))
            .await
            .map_err(|error| error.to_string())?
    }

    fn start_capture(
        &self,
        request: StartConversationRequest,
        hermes_mode: HermesMode,
        hermes_bridge: Option<Arc<HermesBridge>>,
        generation: u64,
    ) -> Result<ConversationStatus, String> {
        let mut t3_thread_id = request
            .t3_thread_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let resolve_voice_llm = || {
            resolve_llm(
                &self.app,
                request.provider_id.as_deref(),
                request.model.as_deref(),
            )
        };
        let (provider_id, model, t3_bridge) = if hermes_mode == HermesMode::Direct {
            t3_thread_id = None;
            let bridge = hermes_bridge
                .as_ref()
                .ok_or("Hermes Gateway is unavailable")?;
            (
                Some("hermes-agent".to_string()),
                Some(bridge.model().to_owned()),
                None,
            )
        } else if t3_thread_id.is_some() {
            let conn = resolve_t3_connection(
                request.t3_mcp_url.as_deref(),
                request.t3_mcp_token.as_deref(),
            )?;
            let bridge = Arc::new(T3Bridge::new(conn)?);
            // Hybrid mode: keep the fast Voice LLM active alongside T3 when available,
            // so the Voice Brain can chat in <1s and call T3 tools + summarize T3 replies.
            match resolve_voice_llm() {
                Ok((provider, _api_key, model)) => (Some(provider.id), Some(model), Some(bridge)),
                Err(_) => (Some("t3_code".to_string()), None, Some(bridge)),
            }
        } else {
            let (provider, _api_key, model) = resolve_voice_llm()?;
            (Some(provider.id), Some(model), None)
        };

        let settings = get_settings(&self.app);
        let workspace_path = request
            .workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                settings
                    .voice_workspace_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
            });

        // Serialize capture commit with stop so a completed probe cannot reopen the mic.
        let mut lifecycle = self
            .capture_lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if lifecycle.startup_generation != generation {
            return Err("Voice Mode startup was cancelled".into());
        }
        let rx = self.session.subscribe_events();
        let capture = self.session.start(StartSessionRequest {
            aec_mode: request.aec_mode,
            fast_silence_ms: request.fast_silence_ms,
            incomplete_silence_ms: request.incomplete_silence_ms,
        })?;

        let mode = request.mode.unwrap_or_default();
        let plan_path = request
            .plan_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                default_plan_path(crate::portable::app_data_dir(&self.app).ok().as_deref())
            });

        let epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.cancel_active_llm();
            inner.state = ConversationState::Listening;
            inner.mode = mode;
            inner.system_prompt = request
                .system_prompt
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    if hermes_mode == HermesMode::Direct {
                        SPOKEN_PROMPT
                    } else {
                        mode.default_prompt()
                    }
                    .to_owned()
                });
            inner.provider_id = provider_id.clone();
            inner.model = model.clone();
            inner.t3_thread_id = t3_thread_id.clone();
            inner.t3_bridge = t3_bridge.clone();
            stop_hermes_runs_locked(&mut inner);
            inner.hermes_mode = hermes_mode;
            inner.hermes_bridge = hermes_bridge;
            inner.workspace_path = workspace_path;
            inner.plan_path = plan_path;
            inner.plan = LivingPlanDocument::new(
                request
                    .plan_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Voice Brainstorm Plan"),
            );
            inner.history.clear();
            inner.diagrams.clear();
            inner.transcript.clear();
            inner.last_error = None;
        }

        lifecycle.active_generation = Some(generation);
        self.running.store(true, Ordering::Release);
        self.spawn_event_loop(rx, generation, capture.epoch);

        if let (Some(bridge), Some(thread_id)) = (t3_bridge, t3_thread_id.clone()) {
            self.spawn_t3_thread_watcher(bridge, thread_id, epoch);
        }

        let (status, payload) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                self.status_locked(&inner),
                overlay_payload_locked(&inner, true),
            )
        };
        crate::overlay::show_voice_overlay(&self.app, payload);

        info!(
            "Voice conversation loop started (provider={provider_id:?}, model={model:?}, t3_thread={t3_thread_id:?}, epoch={epoch})"
        );
        Ok(status)
    }

    /// Start Voice Mode using persisted preferences. If neither a T3 thread nor
    /// a dedicated Voice Mode LLM provider has been saved, automatically binds
    /// to the most recent T3 Code thread when T3 Code is reachable.
    pub fn start_with_saved_defaults(self: &Arc<Self>) {
        let settings = get_settings(&self.app);
        let base_request = StartConversationRequest {
            mode: settings.voice_mode_kind,
            hermes_mode: Some(settings.voice_hermes_mode),
            hermes_url: settings.voice_hermes_url,
            aec_mode: Some(settings.voice_aec_mode),
            t3_thread_id: settings
                .voice_t3_thread_id
                .clone()
                .filter(|s| !s.trim().is_empty()),
            provider_id: settings
                .voice_llm_provider_id
                .clone()
                .filter(|s| !s.trim().is_empty()),
            model: settings
                .voice_llm_model
                .clone()
                .filter(|s| !s.trim().is_empty()),
            workspace_path: settings
                .voice_workspace_path
                .clone()
                .filter(|s| !s.trim().is_empty()),
            ..Default::default()
        };

        let generation = self.begin_startup();
        let convo = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            let mut request = base_request;
            if request.hermes_mode == Some(HermesMode::Direct)
                || request.t3_thread_id.is_some()
                || request.provider_id.is_some()
            {
                if let Err(err) = convo.start_with_generation(request, generation).await {
                    warn!("Failed to start Voice Mode from shortcut: {err}");
                }
                return;
            }
            if let Ok(conn) = resolve_t3_connection(None, None) {
                if let Ok(bridge) = T3Bridge::new(conn) {
                    if let Ok(Ok(raw)) = tokio::time::timeout(
                        std::time::Duration::from_secs(2),
                        bridge.list_threads(1),
                    )
                    .await
                    {
                        if let Some(latest) = raw
                            .get("threads")
                            .and_then(|v| v.as_array())
                            .and_then(|arr| arr.first())
                        {
                            if let Some(id) = latest
                                .get("id")
                                .or_else(|| latest.get("threadId"))
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.trim().is_empty())
                            {
                                let title = latest
                                    .get("title")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Untitled thread");
                                info!(
                                    "Voice Mode shortcut auto-bound to latest T3 thread '{}' ({})",
                                    title, id
                                );
                                request.t3_thread_id = Some(id.to_string());
                            }
                        }
                    }
                }
            }
            if !convo.status().active {
                if let Err(err) = convo.start_with_generation(request, generation).await {
                    warn!("Failed to start Voice Mode from shortcut: {err}");
                }
            }
        });
    }

    pub fn stop(&self) -> ConversationStatus {
        let mut lifecycle = self
            .capture_lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        lifecycle.startup_generation += 1;
        lifecycle.active_generation = None;
        let status = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            end_conversation_locked(
                &mut inner,
                &self.epoch,
                &self.running,
                &self.active_llm_cancel,
            );
            self.status_locked(&inner)
        };
        let _ = self.tts.stop_now("convo_stop");
        let _ = self.session.stop();
        crate::overlay::hide_voice_overlay(&self.app);
        status
    }

    pub fn pause(&self) -> ConversationStatus {
        self.cancel_active_llm();
        let _ = self.tts.stop_now("convo_pause");
        let (status, payload) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.state != ConversationState::Off {
                inner.state = ConversationState::Paused;
            }
            (
                self.status_locked(&inner),
                overlay_payload_locked(&inner, self.running.load(Ordering::Acquire)),
            )
        };
        crate::overlay::update_voice_overlay(&self.app, payload);
        status
    }

    pub fn resume(&self) -> ConversationStatus {
        let (status, payload) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.state == ConversationState::Paused {
                inner.state = ConversationState::Listening;
            }
            (
                self.status_locked(&inner),
                overlay_payload_locked(&inner, self.running.load(Ordering::Acquire)),
            )
        };
        crate::overlay::update_voice_overlay(&self.app, payload);
        status
    }

    /// Submit a text turn directly into the active conversation loop (useful for
    /// hybrid text+voice control or automated verification).
    pub fn send_text_turn(&self, text: String) -> Result<ConversationStatus, String> {
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            return Err("Message text cannot be empty".to_string());
        }
        let epoch = self.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        self.cancel_active_llm();
        let interrupted_spoken = if self.tts.is_active() {
            let summary = self.tts.spoken_summary();
            let _ = self.tts.stop_now("convo_text_turn");
            summary
        } else {
            None
        };
        self.dispatch_turn(trimmed, interrupted_spoken, epoch);
        Ok(self.status())
    }

    pub fn status(&self) -> ConversationStatus {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.status_locked(&inner)
    }

    pub fn get_plan(&self) -> (Option<String>, LivingPlanDocument, String) {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        (
            inner.plan_path.as_ref().map(|p| p.display().to_string()),
            inner.plan.clone(),
            inner.plan.to_markdown(),
        )
    }

    pub fn update_plan(
        &self,
        patch: PlanPatch,
    ) -> Result<(Option<String>, LivingPlanDocument, String), String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let changed = inner.plan.apply_patch(patch);
        if changed {
            if let Some(path) = &inner.plan_path {
                inner.plan.save_atomic(path)?;
            }
        }
        Ok((
            inner.plan_path.as_ref().map(|p| p.display().to_string()),
            inner.plan.clone(),
            inner.plan.to_markdown(),
        ))
    }

    fn status_locked(&self, inner: &ConvoInner) -> ConversationStatus {
        ConversationStatus {
            state: inner.state,
            mode: inner.mode,
            active: inner.state != ConversationState::Off,
            hermes_mode: inner.hermes_mode,
            hermes_connected: inner.state != ConversationState::Off
                && inner.hermes_bridge.is_some(),
            epoch: self.epoch.load(Ordering::Acquire),
            turn_count: inner.history.len(),
            provider_id: inner.provider_id.clone(),
            model: inner.model.clone(),
            t3_thread_id: inner.t3_thread_id.clone(),
            plan_path: inner.plan_path.as_ref().map(|p| p.display().to_string()),
            last_error: inner.last_error.clone(),
        }
    }

    fn cancel_active_llm(&self) {
        if let Some(flag) = self
            .active_llm_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            flag.store(true, Ordering::Release);
        }
    }

    pub async fn delegate_task(
        &self,
        task: String,
        label: Option<String>,
        isolation: Option<String>,
    ) -> Result<DelegatedTaskRecord, String> {
        let task_trimmed = task.trim();
        if task_trimmed.is_empty() {
            return Err("task must not be empty".to_string());
        }
        let bridge = {
            let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            st.t3_bridge.clone()
        };
        let bridge = match bridge {
            Some(b) => b,
            None => {
                let conn = resolve_t3_connection(None, None)?;
                Arc::new(T3Bridge::new(conn)?)
            }
        };

        let task_label = label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                let preview: String = task_trimmed.chars().take(48).collect();
                preview
            });

        let handle = bridge
            .delegate_task(task_trimmed, Some(&task_label), isolation.as_deref())
            .await?;

        let record = DelegatedTaskRecord {
            task_id: handle.task_id.clone(),
            label: task_label.clone(),
            child_thread_id: handle.child_thread_id.clone(),
            work_state: "working".to_string(),
            summary: None,
            announced: false,
        };

        let payload = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            st.delegated_tasks.push(record.clone());
            overlay_payload_locked(&st, self.running.load(Ordering::Acquire))
        };
        crate::overlay::update_voice_overlay(&self.app, payload);

        // Background companion monitor: polls task_status and announces completion via TTS
        let app_for_monitor = self.app.clone();
        let inner = Arc::clone(&self.inner);
        let running = Arc::clone(&self.running);
        let tts = Arc::clone(&self.tts);
        let task_id = handle.task_id;
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let Ok(status) = bridge.task_status(&task_id).await else {
                    continue;
                };
                let (should_announce, payload) = {
                    let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                    let announce = if let Some(entry) =
                        st.delegated_tasks.iter_mut().find(|t| t.task_id == task_id)
                    {
                        entry.work_state = status.work_state.clone();
                        if status.summary.is_some() {
                            entry.summary = status.summary.clone();
                        }
                        if status.is_terminal && !entry.announced {
                            entry.announced = true;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    (
                        announce,
                        overlay_payload_locked(&st, running.load(Ordering::Acquire)),
                    )
                };
                crate::overlay::update_voice_overlay(&app_for_monitor, payload);

                if status.is_terminal {
                    if should_announce && running.load(Ordering::Acquire) {
                        let summary_snippet = status
                            .summary
                            .as_deref()
                            .map(|s| s.chars().take(180).collect::<String>())
                            .unwrap_or_default();
                        let announcement = if summary_snippet.is_empty() {
                            format!("Background task {} finished.", task_label)
                        } else {
                            format!(
                                "Background task {} finished. {}",
                                task_label, summary_snippet
                            )
                        };
                        let _ = tts.speak(SpeakRequest {
                            text: announcement,
                            interrupt: false,
                            max_sentences: None,
                            length_scale: None,
                            model_path: None,
                        });
                    }
                    break;
                }
            }
        });

        Ok(record)
    }

    pub fn active_hermes_tasks(&self) -> Vec<DelegatedTaskRecord> {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.delegated_tasks
            .iter()
            .filter(|task| st.hermes_runs.contains_key(&task.task_id))
            .cloned()
            .collect()
    }

    pub async fn delegate_hermes_task(
        self: &Arc<Self>,
        bridge: Arc<HermesBridge>,
        task: &str,
        label: Option<&str>,
        cancel: &AtomicBool,
    ) -> Result<DelegatedTaskRecord, String> {
        let task = task.trim();
        if task.is_empty() {
            return Err("task must not be empty".into());
        }
        if cancel.load(Ordering::Acquire) {
            return Err("Hermes task cancelled".into());
        }
        let id = bridge.start_run(task).await?;
        let record = DelegatedTaskRecord {
            task_id: id.clone(),
            label: label
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(task)
                .chars()
                .take(48)
                .collect(),
            child_thread_id: None,
            work_state: "working".into(),
            summary: None,
            announced: false,
        };
        let (cancelled, payload) = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let cancelled = st.state == ConversationState::Off
                || cancel.load(Ordering::Acquire)
                || !st
                    .hermes_bridge
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &bridge));
            st.hermes_runs.insert(
                id.clone(),
                TrackedHermesRun {
                    bridge: bridge.clone(),
                    stop_deadline: None,
                },
            );
            st.delegated_tasks.push(record.clone());
            if cancelled {
                queue_hermes_stop(&mut st, &id);
            }
            (
                cancelled,
                overlay_payload_locked(&st, self.running.load(Ordering::Acquire)),
            )
        };
        crate::overlay::update_voice_overlay(&self.app, payload);

        let convo = Arc::clone(self);
        let task = task.to_owned();
        let label = record.label.clone();
        tauri::async_runtime::spawn(async move {
            convo.monitor_hermes_run(bridge, id, label, task).await;
        });
        if cancelled {
            return Err("Hermes task cancelled".into());
        }
        Ok(record)
    }

    async fn monitor_hermes_run(
        &self,
        bridge: Arc<HermesBridge>,
        id: String,
        label: String,
        task: String,
    ) {
        let (state, reply) = loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let deadline = {
                let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let Some(run) = st.hermes_runs.get(&id) else {
                    return;
                };
                run.stop_deadline
            };
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                warn!("Hermes did not confirm that run {id} stopped");
                break ("unknown_outcome".to_owned(), None);
            }
            match bridge.run_status(&id).await {
                Ok(status) => match status["status"].as_str() {
                    Some(
                        state @ ("completed" | "failed" | "cancelled" | "interrupted"
                        | "unknown_outcome"),
                    ) => {
                        let reply = status["output"].as_str().filter(|s| !s.trim().is_empty());
                        break (
                            state.to_owned(),
                            reply.map(|text| text.chars().take(6000).collect::<String>()),
                        );
                    }
                    _ => continue,
                },
                Err(err) => {
                    debug!("Hermes run status unavailable: {err}");
                    continue;
                }
            }
        };

        let (stopping, payload) = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(run) = st.hermes_runs.remove(&id) else {
                return;
            };
            if let Some(record) = st
                .delegated_tasks
                .iter_mut()
                .find(|task| task.task_id == id)
            {
                record.work_state = state.clone();
                record.summary = reply.clone();
            }
            (
                run.stop_deadline.is_some(),
                overlay_payload_locked(&st, self.running.load(Ordering::Acquire)),
            )
        };
        crate::overlay::update_voice_overlay(&self.app, payload);

        if stopping {
            return;
        }
        let announcement_epoch = loop {
            let current_epoch = {
                let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if st.state == ConversationState::Off
                    || !st
                        .hermes_bridge
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &bridge))
                {
                    return;
                }
                (st.state == ConversationState::Listening)
                    .then(|| self.epoch.load(Ordering::Acquire))
            };
            if let Some(epoch) = current_epoch.filter(|_| !self.tts.is_active()) {
                break epoch;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        };
        let raw = if let Some(reply) = reply {
            format!("Hermes task {label} {state}. {reply}")
        } else {
            format!("Hermes task {label} {state}.")
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let spoken = summarize_reply_for_speech(
            &self.app,
            &self.tts,
            &self.inner,
            &self.epoch,
            announcement_epoch,
            &cancel,
            &task,
            &raw,
        )
        .await;
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if self.epoch.load(Ordering::Acquire) != announcement_epoch
            || st.state != ConversationState::Listening
        {
            return;
        }
        if spoken.is_none() {
            let _ = self.tts.speak(SpeakRequest {
                text: raw.chars().take(240).collect(),
                interrupt: false,
                max_sentences: Some(2),
                length_scale: None,
                model_path: None,
            });
        }
        if let Some(record) = st
            .delegated_tasks
            .iter_mut()
            .find(|task| task.task_id == id)
        {
            record.announced = true;
        }
    }

    pub fn list_delegated_tasks(&self) -> Vec<DelegatedTaskRecord> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .delegated_tasks
            .clone()
    }

    pub fn list_diagrams(&self) -> Vec<VoiceDiagram> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .diagrams
            .clone()
    }

    pub fn list_transcript(&self) -> Vec<VoiceTranscriptEntry> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transcript
            .clone()
    }

    /// Create or update a Mermaid diagram shown live in the Voice Canvas.
    pub fn upsert_diagram(
        &self,
        id: Option<String>,
        title: String,
        mermaid: String,
    ) -> VoiceDiagram {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        upsert_diagram_locked(&mut st, id, title, mermaid)
    }

    /// Build a clean markdown handoff document containing the Living Plan and all diagrams.
    pub fn format_handoff_markdown(&self) -> String {
        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = st.plan.to_markdown();
        if !st.diagrams.is_empty() {
            out.push_str("\n## Diagrams\n");
            for d in &st.diagrams {
                out.push_str(&format!(
                    "\n### {}\n\n```mermaid\n{}\n```\n",
                    d.title, d.mermaid
                ));
            }
        }
        out
    }

    /// Send the distilled Living Plan + Mermaid diagrams to the bound (or specified) T3 Code thread.
    pub async fn send_plan_to_t3(
        &self,
        override_thread_id: Option<String>,
    ) -> Result<String, String> {
        let (bridge, thread_id, markdown) = {
            let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let tid = override_thread_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| st.t3_thread_id.clone())
                .or_else(|| get_settings(&self.app).voice_t3_thread_id);
            (
                st.t3_bridge.clone(),
                tid,
                self.format_handoff_markdown_locked(&st),
            )
        };
        let thread_id = thread_id.ok_or_else(|| {
            "No T3 Code thread selected. Pick a thread in Voice Mode settings first.".to_string()
        })?;
        let bridge = match bridge {
            Some(b) => b,
            None => {
                let conn = resolve_t3_connection(None, None)?;
                Arc::new(T3Bridge::new(conn)?)
            }
        };
        let message = format!(
            "Here is the brainstorm plan and diagrams from Handy Voice Mode:\n\n{markdown}"
        );
        bridge.send_message(&thread_id, &message, "auto").await?;
        Ok(format!("Sent plan and diagrams to T3 thread {thread_id}."))
    }

    fn format_handoff_markdown_locked(&self, st: &ConvoInner) -> String {
        let mut out = st.plan.to_markdown();
        if !st.diagrams.is_empty() {
            out.push_str("\n## Diagrams\n");
            for d in &st.diagrams {
                out.push_str(&format!(
                    "\n### {}\n\n```mermaid\n{}\n```\n",
                    d.title, d.mermaid
                ));
            }
        }
        out
    }

    pub async fn cancel_delegated_task(&self, task_id: &str) -> Result<(), String> {
        let (hermes, t3) = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if st.hermes_runs.contains_key(task_id) {
                let bridge = begin_hermes_stop(&mut st, task_id);
                let payload = overlay_payload_locked(&st, self.running.load(Ordering::Acquire));
                (Some((bridge, payload)), None)
            } else {
                (None, st.t3_bridge.clone())
            }
        };
        if let Some((bridge, payload)) = hermes {
            crate::overlay::update_voice_overlay(&self.app, payload);
            return match bridge {
                Some(bridge) => bridge.stop_run(task_id).await,
                None => Ok(()),
            };
        }
        let bridge = match t3 {
            Some(bridge) => bridge,
            None => Arc::new(T3Bridge::new(resolve_t3_connection(None, None)?)?),
        };
        bridge.task_cancel(task_id).await?;
        let payload = {
            let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(entry) = st.delegated_tasks.iter_mut().find(|t| t.task_id == task_id) {
                entry.work_state = "cancelled".to_string();
                entry.announced = true;
            }
            overlay_payload_locked(&st, self.running.load(Ordering::Acquire))
        };
        crate::overlay::update_voice_overlay(&self.app, payload);
        Ok(())
    }

    fn spawn_event_loop(
        &self,
        mut rx: broadcast::Receiver<super::session::VoiceEvent>,
        generation: u64,
        capture_epoch: u64,
    ) {
        let lifecycle = Arc::clone(&self.capture_lifecycle);
        let running = Arc::clone(&self.running);
        let epoch = Arc::clone(&self.epoch);
        let inner = Arc::clone(&self.inner);
        let cancel_slot = Arc::clone(&self.active_llm_cancel);
        let app = self.app.clone();
        let tts = Arc::clone(&self.tts);

        tauri::async_runtime::spawn(async move {
            while running.load(Ordering::Acquire) {
                let event = match rx.recv().await {
                    Ok(event) => event,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        debug!("Voice conversation loop lagged by {n} events");
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                let mut lifecycle = lifecycle.lock().unwrap_or_else(|e| e.into_inner());
                if lifecycle.active_generation != Some(generation) {
                    break;
                }
                if event.epoch < capture_epoch {
                    continue;
                }
                match event.kind {
                    VoiceEventKind::BargeIn { .. } => {
                        if let Some(flag) =
                            cancel_slot.lock().unwrap_or_else(|e| e.into_inner()).take()
                        {
                            flag.store(true, Ordering::Release);
                        }
                    }
                    VoiceEventKind::Command { command } => {
                        use super::commands::VoiceCommand;
                        if matches!(command, VoiceCommand::PauseConversation) {
                            if let Some(flag) =
                                cancel_slot.lock().unwrap_or_else(|e| e.into_inner()).take()
                            {
                                flag.store(true, Ordering::Release);
                            }
                        }
                        let payload = {
                            let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                            match command {
                                VoiceCommand::PauseConversation => {
                                    st.state = ConversationState::Paused;
                                }
                                VoiceCommand::ResumeConversation | VoiceCommand::StopSpeaking
                                    if st.state != ConversationState::Off =>
                                {
                                    st.state = ConversationState::Listening;
                                }
                                _ => {}
                            }
                            overlay_payload_locked(&st, running.load(Ordering::Acquire))
                        };
                        crate::overlay::update_voice_overlay(&app, payload);
                    }
                    VoiceEventKind::Error { message } => {
                        let payload = {
                            let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                            st.last_error = Some(message);
                            if st.state != ConversationState::Off {
                                st.state = ConversationState::Listening;
                            }
                            overlay_payload_locked(&st, running.load(Ordering::Acquire))
                        };
                        crate::overlay::update_voice_overlay(&app, payload);
                    }
                    VoiceEventKind::UserTurn {
                        text,
                        interrupted_spoken_text,
                        ..
                    } => {
                        let turn_epoch = epoch.fetch_add(1, Ordering::AcqRel) + 1;
                        if let Some(flag) =
                            cancel_slot.lock().unwrap_or_else(|e| e.into_inner()).take()
                        {
                            flag.store(true, Ordering::Release);
                        }
                        run_turn_async(
                            app.clone(),
                            Arc::clone(&tts),
                            Arc::clone(&inner),
                            Arc::clone(&epoch),
                            Arc::clone(&cancel_slot),
                            text,
                            interrupted_spoken_text,
                            turn_epoch,
                        );
                    }
                    VoiceEventKind::CancelExecution => {
                        if let Some(flag) =
                            cancel_slot.lock().unwrap_or_else(|e| e.into_inner()).take()
                        {
                            flag.store(true, Ordering::Release);
                        }
                        let (target, payload) = {
                            let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                            stop_hermes_runs_locked(&mut st);
                            if matches!(
                                st.state,
                                ConversationState::Thinking | ConversationState::Speaking
                            ) {
                                st.state = ConversationState::Listening;
                            }
                            (
                                st.t3_bridge.clone().zip(st.t3_thread_id.clone()),
                                overlay_payload_locked(&st, running.load(Ordering::Acquire)),
                            )
                        };
                        crate::overlay::update_voice_overlay(&app, payload);
                        if let Some((bridge, thread_id)) = target {
                            tauri::async_runtime::spawn(async move {
                                if let Err(err) = bridge.interrupt_thread(&thread_id).await {
                                    warn!("T3 thread interrupt failed: {err}");
                                } else {
                                    info!("Interrupted T3 thread {thread_id} via voice command");
                                }
                            });
                        }
                    }
                    VoiceEventKind::SessionStopped => {
                        lifecycle.active_generation = None;
                        lifecycle.startup_generation += 1;
                        {
                            let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                            end_conversation_locked(&mut st, &epoch, &running, &cancel_slot);
                        }
                        let _ = tts.stop_now("session_stopped");
                        crate::overlay::hide_voice_overlay(&app);
                        break;
                    }
                    _ => {}
                }
            }
        });
    }

    fn spawn_t3_thread_watcher(&self, bridge: Arc<T3Bridge>, thread_id: String, start_epoch: u64) {
        let app = self.app.clone();
        let tts = Arc::clone(&self.tts);
        let inner = Arc::clone(&self.inner);
        let epoch = Arc::clone(&self.epoch);
        let running = Arc::clone(&self.running);

        tauri::async_runtime::spawn(async move {
            let mut last_seen = bridge
                .read_latest_assistant_message(&thread_id)
                .await
                .ok()
                .flatten();

            loop {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                if !running.load(Ordering::Acquire) {
                    break;
                }
                let still_bound = {
                    let st = inner.lock().unwrap_or_else(|e| e.into_inner());
                    st.t3_thread_id.as_deref() == Some(thread_id.as_str())
                        && st.state != ConversationState::Off
                };
                if !still_bound {
                    break;
                }
                let Ok(Some(latest)) = bridge.read_latest_assistant_message(&thread_id).await
                else {
                    continue;
                };
                if last_seen.as_deref() == Some(latest.as_str()) {
                    continue;
                }
                last_seen = Some(latest.clone());

                // Skip announcing if user is paused or another turn is actively thinking/speaking.
                let can_announce = {
                    let st = inner.lock().unwrap_or_else(|e| e.into_inner());
                    st.state == ConversationState::Listening
                };
                if !can_announce {
                    continue;
                }

                let (raw_reply, patches) = extract_plan_updates(&latest);
                if raw_reply.trim().is_empty() {
                    continue;
                }
                let watch_cancel = Arc::new(AtomicBool::new(false));
                let cur_epoch = epoch.load(Ordering::Acquire).max(start_epoch);
                let spoken = if let Some(summary) = summarize_reply_for_speech(
                    &app,
                    &tts,
                    &inner,
                    &epoch,
                    cur_epoch,
                    &watch_cancel,
                    "Summarize the latest update from the T3 Code thread.",
                    &raw_reply,
                )
                .await
                {
                    summary
                } else {
                    let _ = tts.speak(SpeakRequest {
                        text: raw_reply.clone(),
                        interrupt: false,
                        max_sentences: Some(3),
                        length_scale: None,
                        model_path: None,
                    });
                    raw_reply
                };

                let payload = {
                    let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                    apply_plan_patches_locked(&mut st, patches);
                    st.history.record_assistant_turn(spoken, false);
                    if st.state == ConversationState::Speaking {
                        st.state = ConversationState::Listening;
                    }
                    overlay_payload_locked(&st, running.load(Ordering::Acquire))
                };
                crate::overlay::update_voice_overlay(&app, payload);
            }
        });
    }

    fn dispatch_turn(
        &self,
        text: String,
        interrupted_spoken_text: Option<String>,
        turn_epoch: u64,
    ) {
        run_turn_async(
            self.app.clone(),
            Arc::clone(&self.tts),
            Arc::clone(&self.inner),
            Arc::clone(&self.epoch),
            Arc::clone(&self.active_llm_cancel),
            text,
            interrupted_spoken_text,
            turn_epoch,
        );
    }
}

fn resolve_llm(
    app: &AppHandle,
    override_provider: Option<&str>,
    override_model: Option<&str>,
) -> Result<(PostProcessProvider, String, String), String> {
    let settings = get_settings(app);
    let provider_id = override_provider
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            settings
                .voice_llm_provider_id
                .as_deref()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or(&settings.post_process_provider_id);
    let provider = settings
        .post_process_providers
        .iter()
        .find(|p| p.id == provider_id)
        .cloned()
        .ok_or_else(|| format!("LLM provider '{provider_id}' not found in settings"))?;
    if is_local_editor_provider(&provider) {
        return Err(
            "Voice Mode cannot use the local dictation cleaner (LocalEditor) as a chat assistant. Select a chat LLM provider (e.g. OpenAI) or a T3 Code thread in Voice Mode settings.".to_string(),
        );
    }
    let api_key = settings
        .post_process_api_keys
        .get(&provider.id)
        .cloned()
        .unwrap_or_default();
    let model = override_model
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            settings
                .voice_llm_model
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned)
        })
        .or_else(|| {
            settings
                .post_process_models
                .get(&provider.id)
                .filter(|m| !m.trim().is_empty())
                .cloned()
        })
        .ok_or_else(|| format!("No model configured for LLM provider '{}'", provider.id))?;
    Ok((provider, api_key, model))
}

fn upsert_diagram_locked(
    st: &mut ConvoInner,
    id: Option<String>,
    title: String,
    mermaid: String,
) -> VoiceDiagram {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let clean_title = title.trim().to_string();
    let clean_mermaid = mermaid
        .trim()
        .trim_start_matches("```mermaid")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim()
        .to_string();
    let target_id = id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| loop {
            let candidate = format!("diagram-{}", st.next_diagram_seq);
            st.next_diagram_seq += 1;
            if !st.diagrams.iter().any(|diagram| diagram.id == candidate) {
                break candidate;
            }
        });

    let diagram = VoiceDiagram {
        id: target_id.clone(),
        title: if clean_title.is_empty() {
            "Architecture Diagram".to_string()
        } else {
            clean_title
        },
        mermaid: clean_mermaid,
        updated_at_ms: now_ms,
    };

    if let Some(existing) = st.diagrams.iter_mut().find(|d| d.id == target_id) {
        *existing = diagram.clone();
    } else {
        st.diagrams.push(diagram.clone());
        if st.diagrams.len() > MAX_DIAGRAMS {
            let excess = st.diagrams.len() - MAX_DIAGRAMS;
            st.diagrams.drain(..excess);
        }
    }
    diagram
}

fn end_conversation_locked(
    st: &mut ConvoInner,
    epoch: &AtomicU64,
    running: &AtomicBool,
    cancel_slot: &Mutex<Option<Arc<AtomicBool>>>,
) {
    running.store(false, Ordering::Release);
    epoch.fetch_add(1, Ordering::AcqRel);
    if let Some(flag) = cancel_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
        flag.store(true, Ordering::Release);
    }
    st.state = ConversationState::Off;
    stop_hermes_runs_locked(st);
}

fn stop_hermes_runs_locked(st: &mut ConvoInner) {
    for id in st.hermes_runs.keys().cloned().collect::<Vec<_>>() {
        queue_hermes_stop(st, &id);
    }
}

fn begin_hermes_stop(st: &mut ConvoInner, id: &str) -> Option<Arc<HermesBridge>> {
    let run = st.hermes_runs.get_mut(id)?;
    if run.stop_deadline.is_some() {
        return None;
    }
    run.stop_deadline = Some(Instant::now() + HERMES_STOP_TIMEOUT);
    if let Some(record) = st
        .delegated_tasks
        .iter_mut()
        .find(|task| task.task_id == id)
    {
        record.work_state = "stopping".into();
        record.announced = true;
    }
    Some(Arc::clone(&run.bridge))
}

fn queue_hermes_stop(st: &mut ConvoInner, id: &str) {
    let Some(bridge) = begin_hermes_stop(st, id) else {
        return;
    };
    let id = id.to_owned();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = bridge.stop_run(&id).await {
            warn!("Could not stop Hermes run {id}: {error}");
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn run_turn_async(
    app: AppHandle,
    tts: Arc<TtsManager>,
    inner: Arc<Mutex<ConvoInner>>,
    epoch: Arc<AtomicU64>,
    cancel_slot: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    user_text: String,
    interrupted_spoken_text: Option<String>,
    turn_epoch: u64,
) {
    let cancel = Arc::new(AtomicBool::new(false));

    let (
        system_prompt,
        turns,
        provider_id_opt,
        model_opt,
        t3_target,
        hermes_bridge,
        hermes_mode,
        workspace_path,
        thinking_payload,
    ) = {
        let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
        if st.state == ConversationState::Off || epoch.load(Ordering::Acquire) != turn_epoch {
            return;
        }
        *cancel_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&cancel));
        st.history
            .record_user_turn(user_text.clone(), interrupted_spoken_text);
        push_transcript_locked(&mut st, "user", user_text.clone(), false, Vec::new());
        st.state = ConversationState::Thinking;
        st.last_error = None;
        (
            st.system_prompt.clone(),
            st.history.as_chat_turns(),
            st.provider_id.clone(),
            st.model.clone(),
            st.t3_bridge.clone().zip(st.t3_thread_id.clone()),
            st.hermes_bridge.clone(),
            st.hermes_mode,
            st.workspace_path.clone(),
            overlay_payload_locked(&st, true),
        )
    };
    crate::overlay::update_voice_overlay(&app, thinking_payload);

    tauri::async_runtime::spawn(async move {
        // Pure T3 mode (no fast Voice LLM configured): forward turn directly to T3 thread.
        if provider_id_opt.as_deref() == Some("t3_code") {
            if let Some((bridge, thread_id)) = t3_target {
                if let Err(err) = bridge.send_message(&thread_id, &user_text, "auto").await {
                    set_error(&app, &inner, &epoch, turn_epoch, err);
                    return;
                }
                if let Err(err) = bridge.wait_for_thread(&thread_id).await {
                    if !cancel.load(Ordering::Acquire) {
                        set_error(&app, &inner, &epoch, turn_epoch, err);
                    }
                    return;
                }
                if cancel.load(Ordering::Acquire) || epoch.load(Ordering::Acquire) != turn_epoch {
                    return;
                }
                match bridge.read_latest_assistant_message(&thread_id).await {
                    Ok(Some(reply)) => {
                        let (raw_reply, patches) = extract_plan_updates(&reply);
                        let spoken = if raw_reply.is_empty() {
                            String::new()
                        } else if let Some(summary) = summarize_reply_for_speech(
                            &app, &tts, &inner, &epoch, turn_epoch, &cancel, &user_text, &raw_reply,
                        )
                        .await
                        {
                            summary
                        } else {
                            if let Err(err) = tts.speak(SpeakRequest {
                                text: raw_reply.clone(),
                                interrupt: true,
                                max_sentences: Some(3),
                                length_scale: None,
                                model_path: None,
                            }) {
                                warn!("Voice T3 reply TTS enqueue failed: {err}");
                            }
                            raw_reply
                        };
                        let payload = {
                            let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                            apply_plan_patches_locked(&mut st, patches);
                            st.history.record_assistant_turn(spoken, false);
                            if epoch.load(Ordering::Acquire) == turn_epoch
                                && st.state != ConversationState::Off
                                && st.state != ConversationState::Paused
                            {
                                st.state = ConversationState::Listening;
                            }
                            overlay_payload_locked(&st, true)
                        };
                        crate::overlay::update_voice_overlay(&app, payload);
                    }
                    Ok(None) => {
                        let payload = {
                            let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                            if epoch.load(Ordering::Acquire) == turn_epoch
                                && st.state == ConversationState::Thinking
                            {
                                st.state = ConversationState::Listening;
                            }
                            overlay_payload_locked(&st, true)
                        };
                        crate::overlay::update_voice_overlay(&app, payload);
                    }
                    Err(err) => set_error(&app, &inner, &epoch, turn_epoch, err),
                }
                return;
            }
        }

        let direct = hermes_bridge
            .as_ref()
            .filter(|_| hermes_mode == HermesMode::Direct);
        let voice_llm = if direct.is_some() {
            None
        } else {
            match resolve_llm(&app, provider_id_opt.as_deref(), model_opt.as_deref()) {
                Ok(llm) => Some(llm),
                Err(error) => {
                    set_error(&app, &inner, &epoch, turn_epoch, error);
                    return;
                }
            }
        };

        let mut effective_system = system_prompt;
        if let Some((_, ref tid)) = t3_target {
            effective_system.push_str(&format!(
                "\nYou are connected to active T3 Code thread '{tid}'. Use `read_t3_thread` to inspect the chat, `send_to_t3_thread` to send coding tasks/prompts asynchronously, and `delegate_t3_task` for background agents. Always summarize tool results in 1 to 3 short spoken sentences."
            ));
        }
        if hermes_bridge.is_some() && direct.is_none() {
            effective_system.push_str("\nUse ask_hermes for quick personal memory, knowledge, and skill requests, delegate_hermes_task for longer work, and hermes_status to check the gateway and background tasks. Keep spoken replies to one to three short sentences.");
        }
        if let Some(ws) = workspace_path.as_ref().filter(|_| direct.is_none()) {
            effective_system.push_str(&format!(
                "\nYou have read-only access to the local project workspace at '{}'. Use `search_workspace`, `read_workspace_file`, and `git_status` when the user asks about the code, and answer concisely in spoken language.",
                ws.display()
            ));
        }

        let mut messages: Vec<serde_json::Value> = Vec::with_capacity(turns.len() + 1);
        if !effective_system.trim().is_empty() {
            messages.push(json!({
                "role": "system",
                "content": effective_system,
            }));
        }
        for turn in turns {
            messages.push(json!({
                "role": turn.role,
                "content": turn.content,
            }));
        }

        let tool_defs = voice_tool_definitions(
            workspace_path.is_some(),
            t3_target.is_some(),
            hermes_bridge.is_some(),
        );
        let tool_ctx = VoiceToolContext {
            convo: app
                .try_state::<Arc<VoiceConversationManager>>()
                .map(|s| Arc::clone(s.inner())),
            hermes_bridge: hermes_bridge.clone(),
            cancel: Arc::clone(&cancel),
            t3_bridge: t3_target.as_ref().map(|(b, _)| Arc::clone(b)),
            bound_t3_thread_id: t3_target.as_ref().map(|(_, tid)| tid.clone()),
            workspace_path: workspace_path.clone(),
        };

        let mut plan_filter = PlanTagFilter::default();
        let mut chunker = ClauseChunker::new();
        let mut first_clause = true;
        let mut combined_text = String::new();
        let mut tools_used: Vec<String> = Vec::new();
        let mut final_err: Option<String> = None;

        for round in 0..MAX_TOOL_ROUNDS {
            if cancel.load(Ordering::Acquire) || epoch.load(Ordering::Acquire) != turn_epoch {
                break;
            }
            let tts_for_stream = Arc::clone(&tts);
            let inner_for_stream = Arc::clone(&inner);
            let epoch_for_stream = Arc::clone(&epoch);
            let app_for_stream = app.clone();
            let round_tools = if round + 1 < MAX_TOOL_ROUNDS {
                Some(tool_defs.clone())
            } else {
                None
            };

            let on_delta = |delta: &str| {
                if epoch_for_stream.load(Ordering::Acquire) != turn_epoch {
                    return false;
                }
                let is_paused_or_off = {
                    let st = inner_for_stream.lock().unwrap_or_else(|e| e.into_inner());
                    matches!(st.state, ConversationState::Paused | ConversationState::Off)
                };
                if is_paused_or_off {
                    return false;
                }
                let clean_delta = plan_filter.push(delta);
                if clean_delta.is_empty() {
                    return true;
                }
                for clause in chunker.push_delta(&clean_delta) {
                    if epoch_for_stream.load(Ordering::Acquire) != turn_epoch {
                        return false;
                    }
                    let interrupt = first_clause;
                    first_clause = false;
                    if let Err(err) = tts_for_stream.speak(SpeakRequest {
                        text: clause,
                        interrupt,
                        max_sentences: None,
                        length_scale: None,
                        model_path: None,
                    }) {
                        warn!("Voice conversation TTS enqueue failed: {err}");
                    } else {
                        let payload = {
                            let mut st = inner_for_stream.lock().unwrap_or_else(|e| e.into_inner());
                            if st.state == ConversationState::Thinking {
                                st.state = ConversationState::Speaking;
                                Some(overlay_payload_locked(&st, true))
                            } else {
                                None
                            }
                        };
                        if let Some(payload) = payload {
                            crate::overlay::update_voice_overlay(&app_for_stream, payload);
                        }
                    }
                }
                true
            };
            let step = if let Some(bridge) = direct {
                let prompt = messages
                    .first()
                    .filter(|message| message["role"] == "system")
                    .and_then(|message| message["content"].as_str());
                bridge
                    .stream_turn(&user_text, prompt, "handy-voice-direct", &cancel, on_delta)
                    .await
                    .map(|text| StreamTurnResult {
                        text,
                        tool_calls: Vec::new(),
                    })
            } else if let Some((provider, api_key, model)) = &voice_llm {
                send_chat_completion_stream_with_tools(
                    provider,
                    api_key.clone(),
                    model,
                    messages.clone(),
                    round_tools,
                    &cancel,
                    on_delta,
                )
                .await
            } else {
                Err("No Voice Mode provider is configured".into())
            };

            match step {
                Ok(turn_res) => {
                    if !turn_res.text.is_empty() {
                        if !combined_text.is_empty() {
                            combined_text.push(' ');
                        }
                        combined_text.push_str(&turn_res.text);
                    }
                    if turn_res.tool_calls.is_empty() {
                        break;
                    }
                    let assistant_tool_calls: Vec<serde_json::Value> = turn_res
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": tc.arguments,
                                }
                            })
                        })
                        .collect();
                    messages.push(json!({
                        "role": "assistant",
                        "content": if turn_res.text.is_empty() { serde_json::Value::Null } else { json!(turn_res.text) },
                        "tool_calls": assistant_tool_calls,
                    }));

                    for tc in &turn_res.tool_calls {
                        if cancel.load(Ordering::Acquire)
                            || epoch.load(Ordering::Acquire) != turn_epoch
                        {
                            break;
                        }
                        debug!("Voice Brain calling tool '{}'", tc.name);
                        if !tools_used.contains(&tc.name) {
                            tools_used.push(tc.name.clone());
                        }
                        let tool_out = execute_tool(&tc.name, &tc.arguments, &tool_ctx).await;
                        messages.push(json!({
                            "role": "tool",
                            "tool_call_id": tc.id,
                            "content": tool_out,
                        }));
                    }
                }
                Err(err) => {
                    final_err = Some(err);
                    break;
                }
            }
        }

        let cancelled =
            cancel.load(Ordering::Acquire) || epoch.load(Ordering::Acquire) != turn_epoch;
        let is_paused_or_off = {
            let st = inner.lock().unwrap_or_else(|e| e.into_inner());
            matches!(st.state, ConversationState::Paused | ConversationState::Off)
        };

        if !cancelled && !is_paused_or_off {
            let filter_tail = plan_filter.finish();
            if !filter_tail.is_empty() {
                for clause in chunker.push_delta(&filter_tail) {
                    let interrupt = first_clause;
                    first_clause = false;
                    let _ = tts.speak(SpeakRequest {
                        text: clause,
                        interrupt,
                        max_sentences: None,
                        length_scale: None,
                        model_path: None,
                    });
                }
            }
            if let Some(tail) = chunker.finish() {
                let _ = tts.speak(SpeakRequest {
                    text: tail,
                    interrupt: first_clause,
                    max_sentences: None,
                    length_scale: None,
                    model_path: None,
                });
            }
        }

        if cancelled || epoch.load(Ordering::Acquire) != turn_epoch {
            return;
        }

        let result = match final_err {
            Some(err) => Err(err),
            None => Ok(combined_text),
        };

        match result {
            Ok(full_text) => {
                if full_text.trim().is_empty() {
                    set_error(
                        &app,
                        &inner,
                        &epoch,
                        turn_epoch,
                        "The Voice Mode provider returned an empty response.".to_string(),
                    );
                    return;
                }
                let (spoken, patches) = extract_plan_updates(&full_text);
                let payload = {
                    let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                    if epoch.load(Ordering::Acquire) != turn_epoch
                        || st.state == ConversationState::Off
                    {
                        return;
                    }
                    apply_plan_patches_locked(&mut st, patches);
                    st.history.record_assistant_turn(spoken.clone(), false);
                    if !spoken.trim().is_empty() {
                        push_transcript_locked(&mut st, "assistant", spoken, false, tools_used);
                    }
                    if st.state != ConversationState::Paused {
                        st.state = ConversationState::Listening;
                    }
                    overlay_payload_locked(&st, true)
                };
                crate::overlay::update_voice_overlay(&app, payload);
            }
            Err(error) => {
                set_error(&app, &inner, &epoch, turn_epoch, error);
            }
        }
    });
}

fn push_transcript_locked(
    st: &mut ConvoInner,
    role: &str,
    content: String,
    interrupted: bool,
    tools_used: Vec<String>,
) {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return;
    }
    let id = st.next_transcript_id;
    st.next_transcript_id += 1;
    st.transcript.push(VoiceTranscriptEntry {
        id,
        role: role.to_string(),
        content: trimmed.to_string(),
        interrupted,
        tools_used,
        timestamp_ms: chrono::Utc::now().timestamp_millis(),
    });
    if st.transcript.len() > MAX_TRANSCRIPT_ENTRIES {
        let excess = st.transcript.len() - MAX_TRANSCRIPT_ENTRIES;
        st.transcript.drain(..excess);
    }
}

fn apply_plan_patches_locked(st: &mut ConvoInner, patches: Vec<PlanPatch>) {
    let mut changed = false;
    for patch in patches {
        changed |= st.plan.apply_patch(patch);
    }
    if changed {
        if let Some(path) = &st.plan_path {
            if let Err(err) = st.plan.save_atomic(path) {
                warn!("Failed saving living plan: {err}");
            }
        }
    }
}

fn overlay_payload_locked(inner: &ConvoInner, active: bool) -> crate::overlay::VoiceOverlayPayload {
    let active_tasks = inner
        .delegated_tasks
        .iter()
        .filter(|t| t.work_state == "working" || t.work_state == "waiting_for_children")
        .count();
    crate::overlay::VoiceOverlayPayload {
        active,
        state: inner.state,
        mode: inner.mode,
        turn_count: inner.history.len(),
        active_tasks,
        t3_bound: inner.t3_thread_id.is_some(),
    }
}

fn set_error(
    app: &AppHandle,
    inner: &Mutex<ConvoInner>,
    epoch: &AtomicU64,
    turn_epoch: u64,
    error: String,
) {
    warn!("Voice conversation error: {error}");
    let payload = {
        let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
        st.last_error = Some(error);
        if epoch.load(Ordering::Acquire) == turn_epoch && st.state != ConversationState::Off {
            st.state = ConversationState::Listening;
        }
        overlay_payload_locked(&st, st.state != ConversationState::Off)
    };
    crate::overlay::update_voice_overlay(app, payload);
}

#[allow(clippy::too_many_arguments)]
async fn summarize_reply_for_speech(
    app: &AppHandle,
    tts: &Arc<TtsManager>,
    inner: &Arc<Mutex<ConvoInner>>,
    epoch: &Arc<AtomicU64>,
    turn_epoch: u64,
    cancel: &Arc<AtomicBool>,
    user_text: &str,
    raw_reply: &str,
) -> Option<String> {
    let settings = get_settings(app);
    let provider_id = settings
        .voice_llm_provider_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&settings.post_process_provider_id);
    let provider = settings
        .post_process_providers
        .iter()
        .find(|p| p.id == provider_id)
        .cloned()?;
    if is_local_editor_provider(&provider) {
        return None;
    }
    let api_key = settings
        .post_process_api_keys
        .get(&provider.id)
        .cloned()
        .unwrap_or_default();
    let model = settings
        .voice_llm_model
        .as_deref()
        .filter(|m| !m.trim().is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            settings
                .post_process_models
                .get(&provider.id)
                .filter(|m| !m.trim().is_empty())
                .cloned()
        })?;

    let clipped_reply: String = raw_reply.chars().take(6000).collect();
    let prompt_turn = ChatTurn {
        role: "user".to_string(),
        content: format!(
            "User asked:\n{user_text}\n\nAgent replied:\n{clipped_reply}\n\nSummarize the reply for spoken voice output in 1 to 3 short sentences."
        ),
    };

    let mut chunker = ClauseChunker::new();
    let mut first_clause = true;
    let result = send_chat_completion_stream(
        &provider,
        api_key,
        &model,
        REPLY_SUMMARY_SYSTEM_PROMPT.to_string(),
        vec![prompt_turn],
        cancel,
        |delta| {
            if epoch.load(Ordering::Acquire) != turn_epoch {
                return false;
            }
            for clause in chunker.push_delta(delta) {
                if epoch.load(Ordering::Acquire) != turn_epoch {
                    return false;
                }
                let interrupt = first_clause;
                first_clause = false;
                if let Err(err) = tts.speak(SpeakRequest {
                    text: clause,
                    interrupt,
                    max_sentences: None,
                    length_scale: None,
                    model_path: None,
                }) {
                    warn!("Voice summary TTS enqueue failed: {err}");
                } else {
                    let payload = {
                        let mut st = inner.lock().unwrap_or_else(|e| e.into_inner());
                        if st.state == ConversationState::Thinking {
                            st.state = ConversationState::Speaking;
                            Some(overlay_payload_locked(&st, true))
                        } else {
                            None
                        }
                    };
                    if let Some(payload) = payload {
                        crate::overlay::update_voice_overlay(app, payload);
                    }
                }
            }
            true
        },
    )
    .await;

    let cancelled = cancel.load(Ordering::Acquire) || epoch.load(Ordering::Acquire) != turn_epoch;
    if !cancelled {
        if let Some(tail) = chunker.finish() {
            let _ = tts.speak(SpeakRequest {
                text: tail,
                interrupt: first_clause,
                max_sentences: None,
                length_scale: None,
                model_path: None,
            });
        }
    }

    match result {
        Ok(text) if !text.trim().is_empty() => Some(text),
        Ok(_) => None,
        Err(err) => {
            warn!("Spoken summary failed, falling back to raw reply: {err}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm_client::parse_sse_delta;
    use crate::settings::PostProcessApiFormat;

    #[test]
    fn session_stopped_invalidates_epoch_and_cancels_foreground_turn() {
        let mut st = ConvoInner {
            state: ConversationState::Thinking,
            ..Default::default()
        };
        let epoch = AtomicU64::new(7);
        let running = AtomicBool::new(true);
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_slot = Mutex::new(Some(Arc::clone(&cancel)));

        end_conversation_locked(&mut st, &epoch, &running, &cancel_slot);

        assert_eq!(st.state, ConversationState::Off);
        assert_eq!(epoch.load(Ordering::Acquire), 8);
        assert!(!running.load(Ordering::Acquire));
        assert!(cancel.load(Ordering::Acquire));
        assert!(cancel_slot.lock().unwrap().is_none());
    }

    #[test]
    fn diagrams_keep_monotonic_ids_after_eviction() {
        let mut st = ConvoInner::default();
        for seq in 1..=MAX_DIAGRAMS + 3 {
            let diagram =
                upsert_diagram_locked(&mut st, None, format!("Diagram {seq}"), "graph TD".into());
            assert_eq!(diagram.id, format!("diagram-{seq}"));
        }
        assert_eq!(st.diagrams.len(), MAX_DIAGRAMS);
        assert_eq!(st.diagrams.first().unwrap().id, "diagram-4");
        assert_eq!(
            st.diagrams.last().unwrap().id,
            format!("diagram-{}", MAX_DIAGRAMS + 3)
        );
    }

    #[test]
    fn clause_chunker_flushes_first_long_clause_early_and_preserves_decimals() {
        let mut chunker = ClauseChunker::new();
        let c1 =
            chunker.push_delta("Мы можем сделать три тарифа для бизнеса с оплатой по локациям, ");
        assert_eq!(
            c1,
            vec!["Мы можем сделать три тарифа для бизнеса с оплатой по локациям,"]
        );
        let c2 = chunker.push_delta("цена около 1.5 тысяч. Проверим биллинг? ");
        assert_eq!(c2, vec!["цена около 1.5 тысяч.", "Проверим биллинг?"]);
        assert_eq!(chunker.finish(), None);
    }

    #[test]
    fn conversation_history_truncates_interrupted_assistant_turn() {
        let mut history = ConversationHistory::default();
        history.record_user_turn("Добавим подписки.".into(), None);
        history.record_assistant_turn(
            "Можем считать по сотрудникам, первый тариф до десяти человек.".into(),
            false,
        );
        history.record_user_turn(
            "Нет, давай по локациям.".into(),
            Some("Можем считать по сотрудникам,".into()),
        );
        let turns = history.as_chat_turns();
        assert_eq!(turns.len(), 3);
        assert_eq!(
            turns[1].content,
            "Можем считать по сотрудникам, [interrupted by user]"
        );
        assert_eq!(turns[2].content, "Нет, давай по локациям.");
    }

    #[test]
    fn sse_parser_handles_openai_and_anthropic_deltas() {
        assert_eq!(
            parse_sse_delta(
                PostProcessApiFormat::OpenAi,
                r#"{"choices":[{"delta":{"content":"Привет"}}]}"#
            )
            .unwrap(),
            Some("Привет".to_string())
        );
        assert_eq!(
            parse_sse_delta(PostProcessApiFormat::OpenAi, "[DONE]").unwrap(),
            None
        );
        assert_eq!(
            parse_sse_delta(
                PostProcessApiFormat::Anthropic,
                r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"Понял"}}"#
            )
            .unwrap(),
            Some("Понял".to_string())
        );
    }

    #[test]
    fn plan_tag_filter_strips_split_plan_update_tags() {
        let mut filter = PlanTagFilter::default();
        let mut out = String::new();
        for chunk in [
            "Отлично, делаем по локациям. ",
            "<plan_",
            "update>{\"goal\":\"Per-location ",
            "pricing\"}</plan_",
            "update> Продолжим?",
        ] {
            out.push_str(&filter.push(chunk));
        }
        out.push_str(&filter.finish());
        assert_eq!(out, "Отлично, делаем по локациям.  Продолжим?");
    }
}
