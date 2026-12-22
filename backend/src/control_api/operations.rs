use super::{http::ApiError, random_hex, VERSION};
use crate::runtime::Backend;
use crate::{
    app_context::{active_app_context, resolve_profile},
    commands,
    managers::{
        audio::{AudioRecordingManager, MicrophoneMode},
        history::HistoryManager,
        model::{ModelManager, ModelSource},
        transcription::TranscriptionManager,
        transcription_jobs::TranscriptionJobManager,
    },
    settings::{
        get_settings, persist_settings, AppProfile, AppSettings, LLMPrompt, OverlayStyle,
        ReplacementRule, VoiceSnippet,
    },
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};
use tokio::sync::Semaphore;

static SETTINGS_UPDATES: Mutex<()> = Mutex::new(());
static DEFERRED_SPEECH: Semaphore = Semaphore::const_new(16);

const REDACTED: &str = "[REDACTED]";

/// Map Control API approval decisions onto Hermes wire values.
/// `"approve"` is accepted as a convenience alias for `"once"`.
pub(super) fn normalize_hermes_approval_decision(decision: &str) -> Result<String, ApiError> {
    let mapped = if decision == "approve" {
        "once"
    } else {
        decision
    };
    if matches!(mapped, "once" | "session" | "always" | "deny") {
        Ok(mapped.to_string())
    } else {
        Err(ApiError::bad(
            "decision must be \"once\", \"session\", \"always\", \"deny\", or \"approve\"",
        ))
    }
}

fn voice_turn_busy(app: &Backend) -> bool {
    use crate::voice::{
        ConversationState, VoiceConversationManager, VoiceSessionManager, VoiceSessionState,
    };

    app.try_state::<crate::TranscriptionCoordinator>()
        .is_some_and(|coordinator| coordinator.is_busy())
        || app
            .try_state::<Arc<AudioRecordingManager>>()
            .is_some_and(|audio| audio.is_recording())
        || app
            .try_state::<Arc<VoiceSessionManager>>()
            .is_some_and(|session| {
                matches!(
                    session.status().state,
                    VoiceSessionState::UserSpeaking | VoiceSessionState::Transcribing
                )
            })
        || app
            .try_state::<Arc<VoiceConversationManager>>()
            .is_some_and(|convo| {
                matches!(
                    convo.status().state,
                    ConversationState::Thinking | ConversationState::Speaking
                )
            })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Status,
    EditorStatus,
    GetSettings,
    PatchSettings,
    ListModels,
    SelectModel,
    DownloadModel,
    GetDictionary,
    UpdateDictionary,
    GetPrompts,
    GetActiveApp,
    ListProfiles,
    UpsertProfile,
    DeleteProfile,
    ListReplacements,
    UpsertReplacement,
    DeleteReplacement,
    ListSnippets,
    UpsertSnippet,
    DeleteSnippet,
    UpsertPrompt,
    DeletePrompt,
    SearchHistory,
    TranscribeFile,
    Toggle,
    Cancel,
    ReeditLast,
    VoiceSpeak,
    VoiceDrawDiagram,
    VoiceStop,
    VoicePause,
    VoiceResume,
    VoiceStatus,
    VoiceSessionStart,
    VoiceSessionStop,
    VoiceSessionStatus,
    VoicePollEvents,
    VoiceConvoStart,
    VoiceConvoStop,
    VoiceConvoPause,
    VoiceConvoResume,
    VoiceConvoStatus,
    VoiceConvoSend,
    OpenWindow,
    VoiceT3Threads,
    VoiceGetPlan,
    VoiceSearchSessions,
    VoiceUpdatePlan,
    VoiceDelegateTask,
    VoiceListTasks,
    VoiceCancelTask,
    ListAudioDevices,
    PlayTestSound,
    SaveHistoryEntry,
    DeleteHistoryEntry,
    RetryHistoryEntry,
    CancelHistoryRetry,
    HistoryAudioPath,
    DeleteModel,
    CancelModelDownload,
    RescanModels,
    UnloadModel,
    ListRetiredModels,
    DeleteRetiredModel,
    DismissNotices,
    VoiceUiState,
    VoiceHermesHealth,
    VoiceApprovalsRespond,
    VoicePlanSendT3,
    VoiceListSessions,
}

impl Operation {
    pub fn success_status(self) -> u16 {
        match self {
            Self::DownloadModel
            | Self::TranscribeFile
            | Self::Toggle
            | Self::ReeditLast
            | Self::VoiceSpeak
            | Self::VoiceConvoSend => 202,
            _ => 200,
        }
    }

    /// Destructive, path-leaking, or user-approval operations stay on private UI IPC.
    pub fn requires_ui_ipc(self) -> bool {
        matches!(
            self,
            Self::DeleteHistoryEntry
                | Self::HistoryAudioPath
                | Self::DeleteModel
                | Self::DeleteRetiredModel
                | Self::VoiceApprovalsRespond
                | Self::VoicePlanSendT3
        )
    }
}

pub(super) struct Control {
    app: Backend,
    file_imports: Arc<Semaphore>,
    privileged: bool,
}

impl Control {
    pub fn new(app: Backend) -> Self {
        Self {
            app,
            file_imports: Arc::new(Semaphore::new(2)),
            privileged: false,
        }
    }

    /// Private UI IPC surface: stays available when the public Control API is off.
    pub fn new_ui(app: Backend) -> Self {
        Self {
            app,
            file_imports: Arc::new(Semaphore::new(2)),
            privileged: true,
        }
    }

    pub fn enabled(&self) -> bool {
        self.privileged || get_settings(&self.app).control_api_enabled
    }

    pub(super) fn app(&self) -> &Backend {
        &self.app
    }

    pub async fn run(&self, operation: Operation, arguments: Value) -> Result<Value, ApiError> {
        use Operation::*;
        if !self.privileged && operation.requires_ui_ipc() {
            return Err(ApiError(404, "Endpoint not found".into()));
        }
        let app = &self.app;
        match operation {
            Status => {
                let settings = get_settings(app);
                let is_recording = commands::audio::is_recording(app.clone());
                let model = commands::transcription::get_model_load_status(app.state())
                    .map_err(ApiError::internal)?;
                let (microphones, outputs) = futures_util::join!(
                    commands::audio::get_available_microphones(),
                    commands::audio::get_available_output_devices(),
                );
                let devices_or_empty = |devices: Result<_, String>| {
                    devices.unwrap_or_else(|error| {
                        log::warn!("Control API device enumeration failed: {error}");
                        Vec::new()
                    })
                };
                let voice_tts = app
                    .try_state::<Arc<crate::voice::TtsManager>>()
                    .map(|tts| tts.status());
                let voice_session = app
                    .try_state::<Arc<crate::voice::VoiceSessionManager>>()
                    .map(|session| session.status());
                let voice_convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .map(|convo| convo.status());
                Ok(json!({
                    "version": VERSION,
                    "is_recording": is_recording,
                    "model_load_status": model,
                    "selected_model": settings.selected_model,
                    "selected_language": settings.selected_language,
                    "selected_microphone": settings.selected_microphone,
                    "post_process_enabled": settings.post_process_enabled,
                    "post_process_paused": crate::actions::post_process_paused(),
                    "post_process_provider_id": settings.post_process_provider_id,
                    "available_microphones": devices_or_empty(microphones),
                    "available_output_devices": devices_or_empty(outputs),
                    "active_notices": crate::notices::get_active_notices(app.state()),
                    "voice_tts": voice_tts,
                    "voice_session": voice_session,
                    "voice_convo": voice_convo,
                }))
            }
            EditorStatus => {
                let settings = get_settings(app);
                if let Some(runtime) = crate::editor::runtime::runtime_from_app(app) {
                    Ok(runtime.status_json(&settings).await)
                } else {
                    Ok(json!({
                        "native_editor_enabled": settings.native_editor_enabled,
                        "compat_port": settings.native_editor_compat_port,
                        "compat_running": false,
                        "service_running": false,
                    }))
                }
            }
            GetSettings => serialize(redact(get_settings(app))),
            ListModels => serialize(app.state::<Arc<ModelManager>>().get_available_models()),
            GetDictionary => serialize(get_settings(app).custom_words),
            GetPrompts => Ok(prompt_list(&get_settings(app))),
            GetActiveApp => {
                let context = active_app_context();
                let settings = get_settings(app);
                let profile_id = settings
                    .app_profiles_enabled
                    .then(|| resolve_profile(&settings.app_profiles, &context))
                    .flatten()
                    .map(|profile| &profile.id);
                Ok(json!({
                    "bundle_id": context.bundle_id,
                    "app_name": context.app_name,
                    "matched_profile_id": profile_id,
                }))
            }
            ListProfiles => serialize(get_settings(app).app_profiles),
            ListReplacements => serialize(get_settings(app).replacement_rules),
            ListSnippets => list_snippets(&get_settings(app)),
            SearchHistory => {
                let args: HistoryQuery = decode(arguments)?;
                let limit = args.limit.unwrap_or(50);
                if !(1..=100).contains(&limit) {
                    return Err(ApiError::bad("limit must be between 1 and 100"));
                }
                let history = app.state::<Arc<HistoryManager>>().clone();
                if let Some(id) = args.id {
                    if args.cursor.is_some() || args.q.is_some() {
                        return Err(ApiError::bad("id cannot be combined with cursor or q"));
                    }
                    let entry = history
                        .get_entry_by_id(id)
                        .await
                        .map_err(ApiError::internal)?;
                    return Ok(
                        json!({"entries": entry.as_slice(), "has_more": false, "next_cursor": null}),
                    );
                }
                tokio::task::spawn_blocking(move || {
                    let page = history.search_history(args.cursor, limit, args.q.as_deref())
                        .map_err(ApiError::internal)?;
                    let next_cursor = page.entries.last().filter(|_| page.has_more).map(|entry| entry.id);
                    Ok(json!({"entries": page.entries, "has_more": page.has_more, "next_cursor": next_cursor}))
                }).await.map_err(ApiError::internal)?
            }
            DownloadModel => {
                let ModelArgs { model_id } = decode(arguments)?;
                let models = app.state::<Arc<ModelManager>>();
                let model = models
                    .get_model_info(&model_id)
                    .ok_or_else(|| ApiError(404, "Model not found".into()))?;
                if model.is_downloading
                    || (model.is_downloaded && matches!(model.source, ModelSource::Local))
                {
                    return Ok(json!({"model_id": model_id, "queued": false}));
                }
                if matches!(model.source, ModelSource::Local) {
                    return Err(ApiError(409, "No download source for model".into()));
                }
                let handle = app.clone();
                let queued_id = model_id.clone();
                crate::runtime::spawn(async move {
                    let _ =
                        commands::models::download_model(handle.clone(), handle.state(), queued_id)
                            .await;
                });
                Ok(json!({"model_id": model_id, "queued": true}))
            }
            TranscribeFile => {
                let FileArgs { path } = decode(arguments)?;
                let path = PathBuf::from(path);
                if !path.is_absolute() {
                    return Err(ApiError::bad("path must be absolute"));
                }
                let permit = self
                    .file_imports
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| ApiError(503, "Too many file imports in progress".into()))?;
                let jobs = app.state::<Arc<TranscriptionJobManager>>().clone();
                let entry = tokio::task::spawn_blocking(move || {
                    // Keep the slot until decoding finishes, even if the HTTP request times out.
                    let _permit = permit;
                    jobs.transcribe_file(path)
                })
                .await
                .map_err(ApiError::internal)?
                .map_err(|error| ApiError::bad(error.to_string()))?;
                serialize(entry)
            }
            Toggle => {
                let binding = decode::<ToggleArgs>(arguments)?.binding();
                crate::signal_handle::send_transcription_input(app, binding, "Control API");
                Ok(json!({"queued": true}))
            }
            ReeditLast => {
                crate::actions::reedit_last(app);
                Ok(json!({"queued": true}))
            }
            Cancel => {
                let handle = app.clone();
                tokio::task::spawn_blocking(move || {
                    crate::utils::cancel_current_operation(&handle)
                })
                .await
                .map_err(ApiError::internal)?;
                Ok(json!({"ok": true}))
            }
            VoiceSpeak => {
                #[derive(Deserialize)]
                struct SpeakArgs {
                    #[serde(flatten)]
                    request: crate::voice::SpeakRequest,
                    #[serde(default)]
                    defer_if_busy: bool,
                }
                let SpeakArgs {
                    mut request,
                    defer_if_busy,
                } = decode(arguments)?;
                let tts = app
                    .try_state::<Arc<crate::voice::TtsManager>>()
                    .ok_or_else(|| ApiError(503, "Voice TTS manager unavailable".into()))?
                    .clone();
                if defer_if_busy {
                    request.interrupt = false;
                    let slot = DEFERRED_SPEECH
                        .try_acquire()
                        .map_err(|_| ApiError(503, "Deferred speech queue is full".into()))?;
                    let app = app.clone();
                    let mut speech = tokio::spawn(async move {
                        let _slot = slot;
                        loop {
                            if !voice_turn_busy(&app) {
                                let app = app.clone();
                                let tts = tts.clone();
                                // Check again on the playback dispatch thread in case a turn
                                // began while the blocking task was waiting to be scheduled.
                                let ready = tokio::task::spawn_blocking(move || {
                                    if voice_turn_busy(&app) {
                                        return Ok(Err(request));
                                    }
                                    tts.speak(request).map(Ok).map_err(ApiError::bad)
                                })
                                .await
                                .map_err(ApiError::internal)??;
                                match ready {
                                    Ok(status) => return serialize(status),
                                    Err(pending) => request = pending,
                                }
                            }
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                    });
                    return match tokio::time::timeout(Duration::from_secs(8), &mut speech).await {
                        Ok(result) => result.map_err(ApiError::internal)?,
                        Err(_) => {
                            tokio::spawn(async move {
                                if !matches!(speech.await, Ok(Ok(_))) {
                                    log::warn!("Could not play deferred voice speech");
                                }
                            });
                            Ok(json!({"deferred": true, "queued": true}))
                        }
                    };
                }
                let status = tokio::task::spawn_blocking(move || tts.speak(request))
                    .await
                    .map_err(ApiError::internal)?
                    .map_err(ApiError::bad)?;
                serialize(status)
            }
            VoiceDrawDiagram => {
                #[derive(Deserialize)]
                struct DiagramArgs {
                    id: Option<String>,
                    title: String,
                    mermaid: String,
                }
                let args: DiagramArgs = decode(arguments)?;
                if args.title.trim().is_empty() || args.mermaid.trim().is_empty() {
                    return Err(ApiError::bad(
                        "Diagram title and Mermaid source must not be empty",
                    ));
                }
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                serialize(convo.upsert_diagram(args.id, args.title, args.mermaid))
            }
            VoiceStop => {
                let tts = app
                    .try_state::<Arc<crate::voice::TtsManager>>()
                    .ok_or_else(|| ApiError(503, "Voice TTS manager unavailable".into()))?;
                serialize(tts.stop_now("api"))
            }
            VoicePause => {
                let tts = app
                    .try_state::<Arc<crate::voice::TtsManager>>()
                    .ok_or_else(|| ApiError(503, "Voice TTS manager unavailable".into()))?;
                serialize(tts.pause())
            }
            VoiceResume => {
                let tts = app
                    .try_state::<Arc<crate::voice::TtsManager>>()
                    .ok_or_else(|| ApiError(503, "Voice TTS manager unavailable".into()))?;
                serialize(tts.resume())
            }
            VoiceStatus => {
                let tts = app
                    .try_state::<Arc<crate::voice::TtsManager>>()
                    .ok_or_else(|| ApiError(503, "Voice TTS manager unavailable".into()))?;
                serialize(tts.status())
            }
            VoiceSessionStart => {
                let request: crate::voice::StartSessionRequest = decode(arguments)?;
                let session = app
                    .try_state::<Arc<crate::voice::VoiceSessionManager>>()
                    .ok_or_else(|| ApiError(503, "Voice session manager unavailable".into()))?
                    .clone();
                let status = tokio::task::spawn_blocking(move || session.start(request))
                    .await
                    .map_err(ApiError::internal)?
                    .map_err(|error| ApiError(409, error))?;
                serialize(status)
            }
            VoiceSessionStop => {
                let session = app
                    .try_state::<Arc<crate::voice::VoiceSessionManager>>()
                    .ok_or_else(|| ApiError(503, "Voice session manager unavailable".into()))?
                    .clone();
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .cloned();
                let status = tokio::task::spawn_blocking(move || {
                    if let Some(convo) = convo {
                        convo.stop();
                        session.status()
                    } else {
                        session.stop()
                    }
                })
                .await
                .map_err(ApiError::internal)?;
                serialize(status)
            }
            VoiceSessionStatus => {
                let session = app
                    .try_state::<Arc<crate::voice::VoiceSessionManager>>()
                    .ok_or_else(|| ApiError(503, "Voice session manager unavailable".into()))?;
                serialize(session.status())
            }
            VoicePollEvents => {
                #[derive(Deserialize, Default)]
                struct PollArgs {
                    #[serde(default)]
                    since: u64,
                    limit: Option<usize>,
                }
                let args: PollArgs = decode(arguments)?;
                let limit = args.limit.unwrap_or(50).clamp(1, 200);
                let session = app
                    .try_state::<Arc<crate::voice::VoiceSessionManager>>()
                    .ok_or_else(|| ApiError(503, "Voice session manager unavailable".into()))?;
                let events = session.poll_events(args.since, limit);
                let next_since = events.last().map(|e| e.seq).unwrap_or(args.since);
                Ok(json!({
                    "events": events,
                    "next_since": next_since,
                    "session": session.status(),
                }))
            }
            VoiceConvoStart => {
                let mut request: crate::voice::StartConversationRequest = decode(arguments)?;
                if !self.privileged {
                    request.plan_path = None;
                    request.hermes_url = None;
                }
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| ApiError(503, "Voice conversation manager unavailable".into()))?
                    .clone();
                let status = convo
                    .start(request)
                    .await
                    .map_err(|error| ApiError(409, error))?;
                serialize(status)
            }
            VoiceConvoStop => {
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| ApiError(503, "Voice conversation manager unavailable".into()))?
                    .clone();
                let status = tokio::task::spawn_blocking(move || convo.stop())
                    .await
                    .map_err(ApiError::internal)?;
                serialize(status)
            }
            VoiceConvoPause => {
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                serialize(convo.pause())
            }
            VoiceConvoResume => {
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                serialize(convo.resume())
            }
            OpenWindow => {
                #[derive(Deserialize, Default)]
                struct OpenWindowArgs {
                    target: Option<String>,
                }
                let args: OpenWindowArgs = if arguments.is_null()
                    || arguments
                        .as_object()
                        .is_some_and(|object| object.is_empty())
                {
                    OpenWindowArgs::default()
                } else {
                    decode(arguments)?
                };
                if let Some(target) = args.target.as_deref() {
                    if target != "settings" && target != "voice-canvas" {
                        return Err(ApiError::bad(
                            "target must be \"settings\" or \"voice-canvas\"",
                        ));
                    }
                }
                let target = args.target.unwrap_or_else(|| "settings".into());
                crate::events::request_open_window(app, target.as_str())
                    .ok_or_else(|| ApiError(503, "UI event bus unavailable".into()))?;
                Ok(json!({"ok": true, "target": target}))
            }
            VoiceConvoStatus => {
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                serialize(convo.status())
            }
            VoiceConvoSend => {
                #[derive(Deserialize)]
                struct SendArgs {
                    text: String,
                }
                let args: SendArgs = decode(arguments)?;
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                let status = convo.send_text_turn(args.text).map_err(ApiError::bad)?;
                serialize(status)
            }
            VoiceT3Threads => {
                #[derive(Deserialize, Default)]
                struct ThreadsArgs {
                    limit: Option<usize>,
                    t3_mcp_url: Option<String>,
                    t3_mcp_token: Option<String>,
                }
                let args: ThreadsArgs = decode(arguments)?;
                let conn = crate::voice::t3_bridge::resolve_t3_connection(
                    args.t3_mcp_url.as_deref(),
                    args.t3_mcp_token.as_deref(),
                )
                .map_err(|e| ApiError(503, e))?;
                let bridge =
                    crate::voice::t3_bridge::T3Bridge::new(conn).map_err(ApiError::internal)?;
                bridge
                    .list_threads(args.limit.unwrap_or(20))
                    .await
                    .map_err(|e| ApiError(502, e))
            }
            VoiceSearchSessions => {
                #[derive(Deserialize)]
                struct Args {
                    query: String,
                    limit: Option<usize>,
                }
                let Args { query, limit } = decode(arguments)?;
                let limit = limit.unwrap_or(10);
                if query.trim().is_empty() {
                    return Err(ApiError(400, "query must not be empty".into()));
                }
                if !(1..=20).contains(&limit) {
                    return Err(ApiError(400, "limit must be between 1 and 20".into()));
                }
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                let convo = Arc::clone(convo);
                let hits = tokio::task::spawn_blocking(move || {
                    convo.search_session_records(&query, limit)
                })
                .await
                .map_err(|err| ApiError::internal(err.to_string()))?
                .map_err(ApiError::internal)?;
                serialize(&hits)
            }
            VoiceGetPlan => {
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                let (path, plan, markdown) = convo.get_plan();
                Ok(json!({
                    "plan_path": path,
                    "plan": plan,
                    "markdown": markdown,
                }))
            }
            VoiceUpdatePlan => {
                let patch: crate::voice::PlanPatch = decode(arguments)?;
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                let (path, plan, markdown) =
                    convo.update_plan(patch).map_err(ApiError::internal)?;
                Ok(json!({
                    "plan_path": path,
                    "plan": plan,
                    "markdown": markdown,
                }))
            }
            VoiceDelegateTask => {
                #[derive(Deserialize)]
                struct DelegateArgs {
                    task: String,
                    label: Option<String>,
                    isolation: Option<String>,
                }
                let args: DelegateArgs = decode(arguments)?;
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                let record = convo
                    .delegate_task(args.task, args.label, args.isolation)
                    .await
                    .map_err(|e| ApiError(502, e))?;
                serialize(record)
            }
            VoiceListTasks => {
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                Ok(json!({ "tasks": convo.list_delegated_tasks() }))
            }
            VoiceCancelTask => {
                #[derive(Deserialize)]
                struct CancelTaskArgs {
                    task_id: String,
                }
                let args: CancelTaskArgs = decode(arguments)?;
                let convo = app
                    .try_state::<Arc<crate::voice::VoiceConversationManager>>()
                    .ok_or_else(|| {
                        ApiError(503, "Voice conversation manager unavailable".into())
                    })?;
                convo
                    .cancel_delegated_task(&args.task_id)
                    .await
                    .map_err(|e| ApiError(502, e))?;
                Ok(json!({ "cancelled": true, "task_id": args.task_id }))
            }
            ListAudioDevices => list_audio_devices(app).await,
            PlayTestSound => {
                #[derive(Deserialize)]
                struct SoundArgs {
                    kind: String,
                }
                let args: SoundArgs = decode(arguments)?;
                if args.kind != "start" && args.kind != "stop" {
                    return Err(ApiError::bad("kind must be \"start\" or \"stop\""));
                }
                commands::audio::play_test_sound(app.clone(), args.kind).await;
                Ok(json!({"ok": true}))
            }
            SaveHistoryEntry => {
                #[derive(Deserialize)]
                struct SaveArgs {
                    id: i64,
                    saved: bool,
                }
                let args: SaveArgs = decode(arguments)?;
                let history = app.state::<Arc<HistoryManager>>().clone();
                history
                    .set_saved_status(args.id, args.saved)
                    .await
                    .map_err(ApiError::internal)?;
                crate::events::publish_history_changed(app, args.id);
                Ok(json!({"id": args.id, "saved": args.saved}))
            }
            DeleteHistoryEntry => {
                #[derive(Deserialize)]
                struct IdArgs {
                    id: i64,
                }
                let args: IdArgs = decode(arguments)?;
                let jobs = app.state::<Arc<TranscriptionJobManager>>();
                jobs.cancel(args.id).map_err(ApiError::internal)?;
                app.state::<Arc<HistoryManager>>()
                    .delete_entry(args.id)
                    .await
                    .map_err(ApiError::internal)?;
                crate::events::publish_history_deleted(app, vec![args.id]);
                Ok(json!({"ok": true, "id": args.id}))
            }
            RetryHistoryEntry => {
                #[derive(Deserialize)]
                struct IdArgs {
                    id: i64,
                }
                let args: IdArgs = decode(arguments)?;
                app.state::<Arc<TranscriptionJobManager>>()
                    .retry(args.id)
                    .map_err(|error| ApiError::bad(error.to_string()))?;
                crate::events::publish_history_changed(app, args.id);
                Ok(json!({"ok": true, "id": args.id}))
            }
            CancelHistoryRetry => {
                #[derive(Deserialize)]
                struct IdArgs {
                    id: i64,
                }
                let args: IdArgs = decode(arguments)?;
                app.state::<Arc<TranscriptionJobManager>>()
                    .cancel(args.id)
                    .map_err(ApiError::internal)?;
                crate::events::publish_history_changed(app, args.id);
                Ok(json!({"ok": true, "id": args.id}))
            }
            HistoryAudioPath => {
                #[derive(Deserialize)]
                struct IdArgs {
                    id: i64,
                }
                let args: IdArgs = decode(arguments)?;
                let history = app.state::<Arc<HistoryManager>>().clone();
                let entry = history
                    .get_entry_by_id(args.id)
                    .await
                    .map_err(ApiError::internal)?
                    .ok_or_else(|| ApiError(404, "History entry not found".into()))?;
                if entry.file_name.trim().is_empty() {
                    return Err(ApiError(404, "History audio file not found".into()));
                }
                let path = history.get_audio_file_path(&entry.file_name);
                if !path.is_file() {
                    return Err(ApiError(404, "History audio file not found".into()));
                }
                Ok(json!({"path": path.to_string_lossy()}))
            }
            DeleteModel => {
                #[derive(Deserialize)]
                struct ModelIdArgs {
                    id: String,
                }
                let args: ModelIdArgs = decode(arguments)?;
                delete_model(app, &args.id).await?;
                Ok(json!({"ok": true, "id": args.id}))
            }
            CancelModelDownload => {
                #[derive(Deserialize)]
                struct ModelIdArgs {
                    id: String,
                }
                let args: ModelIdArgs = decode(arguments)?;
                app.state::<Arc<ModelManager>>()
                    .cancel_download(&args.id)
                    .map_err(|error| ApiError::bad(error.to_string()))?;
                Ok(json!({"ok": true, "id": args.id}))
            }
            RescanModels => {
                let models = app.state::<Arc<ModelManager>>().clone();
                tokio::task::spawn_blocking(move || models.rescan_local_models())
                    .await
                    .map_err(ApiError::internal)?
                    .map_err(|error| ApiError::internal(error.to_string()))?;
                Ok(json!({"ok": true}))
            }
            UnloadModel => {
                let transcription = app.state::<Arc<TranscriptionManager>>();
                transcription
                    .ensure_model_unlocked()
                    .map_err(ApiError::internal)?;
                transcription.request_unload();
                Ok(json!({"ok": true}))
            }
            ListRetiredModels => serialize(app.state::<Arc<ModelManager>>().get_retired_models()),
            DeleteRetiredModel => {
                #[derive(Deserialize)]
                struct ModelIdArgs {
                    id: String,
                }
                let args: ModelIdArgs = decode(arguments)?;
                app.state::<Arc<ModelManager>>()
                    .delete_retired_model(&args.id)
                    .map_err(|error| ApiError::internal(error.to_string()))?;
                Ok(json!({"ok": true, "id": args.id}))
            }
            DismissNotices => {
                #[derive(Deserialize, Default)]
                struct DismissArgs {
                    source: Option<String>,
                    code: Option<String>,
                }
                let args: DismissArgs = if arguments.is_null() {
                    DismissArgs::default()
                } else {
                    decode(arguments)?
                };
                let source = match args.source.as_deref() {
                    Some(value) => Some(
                        crate::notices::parse_notice_source(value)
                            .ok_or_else(|| ApiError::bad("Unknown notice source"))?,
                    ),
                    None => None,
                };
                let code = match args.code.as_deref() {
                    Some(value) => Some(
                        crate::notices::parse_notice_code(value)
                            .ok_or_else(|| ApiError::bad("Unknown notice code"))?,
                    ),
                    None => None,
                };
                let cleared = crate::notices::dismiss_filtered(app, source, code);
                Ok(json!({"ok": true, "cleared": cleared}))
            }
            VoiceUiState => {
                let cursor = arguments.get("cursor").and_then(Value::as_str);
                serialize(
                    commands::voice::voice_get_state(app, cursor).map_err(ApiError::internal)?,
                )
            }
            VoiceHermesHealth => {
                let status = commands::voice::voice_check_hermes_status(app.clone(), None).await;
                serialize(status)
            }
            VoiceApprovalsRespond => {
                #[derive(Deserialize)]
                struct ApprovalArgs {
                    task_id: String,
                    approval_id: String,
                    decision: String,
                }
                let args: ApprovalArgs = decode(arguments)?;
                let decision = normalize_hermes_approval_decision(&args.decision)?;
                commands::voice::voice_approve_hermes_task(
                    app.clone(),
                    args.task_id,
                    decision,
                    args.approval_id,
                )
                .await
                .map_err(|error| ApiError(502, error))?;
                crate::events::publish_voice_ui_changed(app);
                Ok(json!({"ok": true}))
            }
            VoicePlanSendT3 => {
                #[derive(Deserialize, Default)]
                struct PlanArgs {
                    thread_id: Option<String>,
                }
                let args: PlanArgs = if arguments.is_null()
                    || arguments
                        .as_object()
                        .is_some_and(|object| object.is_empty())
                {
                    PlanArgs::default()
                } else {
                    decode(arguments)?
                };
                let result = commands::voice::voice_send_plan_to_t3(app.clone(), args.thread_id)
                    .await
                    .map_err(|error| ApiError(502, error))?;
                crate::events::publish_voice_ui_changed(app);
                Ok(json!({"ok": true, "result": result}))
            }
            VoiceListSessions => {
                #[derive(Deserialize, Default)]
                struct SessionArgs {
                    limit: Option<usize>,
                }
                let args: SessionArgs = if arguments.is_null() {
                    SessionArgs::default()
                } else {
                    decode(arguments).unwrap_or_default()
                };
                let records = commands::voice::voice_list_session_records(app.clone(), args.limit)
                    .await
                    .map_err(ApiError::internal)?;
                serialize(records)
            }
            PatchSettings | SelectModel | UpdateDictionary | UpsertPrompt | DeletePrompt
            | UpsertProfile | DeleteProfile | UpsertReplacement | DeleteReplacement
            | UpsertSnippet | DeleteSnippet => {
                let handle = app.clone();
                let remote = !self.privileged;
                tokio::task::spawn_blocking(move || update(&handle, operation, arguments, remote))
                    .await
                    .map_err(ApiError::internal)?
            }
        }
    }
}

async fn list_audio_devices(app: &Backend) -> Result<Value, ApiError> {
    let settings = get_settings(app);
    let (microphones, outputs) = futures_util::join!(
        commands::audio::get_available_microphones(),
        commands::audio::get_available_output_devices(),
    );
    let selected_microphone = settings
        .selected_microphone
        .clone()
        .unwrap_or_else(|| "default".into());
    let channels = commands::audio::get_microphone_channels(selected_microphone.clone())
        .await
        .unwrap_or(1);
    Ok(json!({
        "microphones": microphones.unwrap_or_default(),
        "output_devices": outputs.unwrap_or_default(),
        "selected_microphone": selected_microphone,
        "selected_output_device": settings.selected_output_device.clone().unwrap_or_else(|| "default".into()),
        "clamshell_microphone": settings.clamshell_microphone.clone().unwrap_or_else(|| "default".into()),
        "selected_channel": settings.selected_channel,
        "channels": channels,
    }))
}

async fn delete_model(app: &Backend, model_id: &str) -> Result<(), ApiError> {
    let settings = get_settings(app);
    if settings.selected_model == model_id {
        let transcription = app.state::<Arc<TranscriptionManager>>();
        transcription
            .ensure_model_unlocked()
            .map_err(ApiError::internal)?;
        let tm = Arc::clone(transcription);
        crate::runtime::spawn_blocking(move || tm.unload_model())
            .await
            .map_err(ApiError::internal)?
            .map_err(ApiError::internal)?;
        let mut settings = get_settings(app);
        settings.selected_model = String::new();
        persist_settings(app, &settings).map_err(ApiError::internal)?;
    }
    app.state::<Arc<ModelManager>>()
        .delete_model(model_id)
        .map_err(|error| ApiError::internal(error.to_string()))?;
    Ok(())
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value).map_err(|error| ApiError::bad(error.to_string()))
}

fn serialize<T: Serialize>(value: T) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(ApiError::internal)
}

#[derive(Deserialize)]
struct ModelArgs {
    model_id: String,
}
#[derive(Deserialize)]
struct FileArgs {
    path: String,
}
#[derive(Deserialize)]
struct ToggleArgs {
    mode: Option<RecordingMode>,
    #[serde(default)]
    post_process: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RecordingMode {
    Transcribe,
    PostProcess,
    EditSelection,
}

impl ToggleArgs {
    fn binding(&self) -> &'static str {
        match self.mode {
            Some(RecordingMode::Transcribe) => "transcribe",
            Some(RecordingMode::EditSelection) => "edit_selection",
            Some(RecordingMode::PostProcess) => "transcribe_with_post_process",
            None if self.post_process => "transcribe_with_post_process",
            None => "transcribe",
        }
    }
}
#[derive(Deserialize)]
struct HistoryQuery {
    id: Option<i64>,
    cursor: Option<i64>,
    limit: Option<usize>,
    q: Option<String>,
}
#[derive(Deserialize)]
struct PatchArgs {
    patch: Value,
}
#[derive(Deserialize)]
pub(super) struct DictionaryArgs {
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
}
#[derive(Deserialize)]
struct PromptArgs {
    id: Option<String>,
    name: String,
    prompt: String,
    select: Option<bool>,
}
#[derive(Deserialize)]
struct DeleteArgs {
    id: String,
}

fn update(
    app: &Backend,
    operation: Operation,
    arguments: Value,
    remote: bool,
) -> Result<Value, ApiError> {
    let _guard = SETTINGS_UPDATES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if remote && !get_settings(app).control_api_enabled {
        return Err(ApiError(503, "Control API disabled".into()));
    }
    if operation == Operation::SelectModel {
        let ModelArgs { model_id } = decode(arguments)?;
        commands::models::switch_active_model(app, &model_id)
            .map_err(|error| ApiError(409, error))?;
        settings_changed(app, false);
        return Ok(json!({"selected_model": model_id}));
    }
    let persisted = crate::settings::with_disk_job_settings(|| {
        update_locked(app, operation, arguments, remote)
    })?;
    if operation == Operation::PatchSettings {
        if let Err(error) = apply_audio_settings(app, &persisted.previous, &persisted.settings) {
            let restored = crate::settings::with_disk_job_settings(|| {
                let mut restored = get_settings(app);
                rollback_audio_settings(&mut restored, &persisted.previous, &persisted.settings);
                crate::settings::persist_settings_locked(app, &restored)
                    .map_err(ApiError::internal)?;
                Ok::<_, ApiError>(restored)
            });
            match restored {
                Ok(restored) => {
                    if let Err(error) = apply_audio_settings(app, &persisted.settings, &restored) {
                        log::warn!("Could not restore audio settings: {error}");
                    }
                    apply_runtime_settings(
                        app,
                        &persisted.previous,
                        &restored,
                        persisted.editor_keys_in_patch,
                    );
                    settings_changed(
                        app,
                        persisted.previous.selected_microphone != restored.selected_microphone,
                    );
                }
                Err(rollback_error) => {
                    apply_runtime_settings(
                        app,
                        &persisted.previous,
                        &persisted.settings,
                        persisted.editor_keys_in_patch,
                    );
                    settings_changed(
                        app,
                        persisted.previous.selected_microphone
                            != persisted.settings.selected_microphone,
                    );
                    return Err(rollback_error);
                }
            }
            return Err(ApiError(409, error.to_string()));
        }
        apply_runtime_settings(
            app,
            &persisted.previous,
            &persisted.settings,
            persisted.editor_keys_in_patch,
        );
    }
    settings_changed(
        app,
        persisted.previous.selected_microphone != persisted.settings.selected_microphone,
    );
    Ok(persisted.result)
}

struct PersistedSettingsUpdate {
    result: Value,
    previous: AppSettings,
    settings: AppSettings,
    editor_keys_in_patch: bool,
}

fn update_locked(
    app: &Backend,
    operation: Operation,
    arguments: Value,
    remote: bool,
) -> Result<PersistedSettingsUpdate, ApiError> {
    let previous = get_settings(app);
    let mut settings = previous.clone();
    let mut editor_keys_in_patch = false;
    let result = match operation {
        Operation::PatchSettings => {
            let PatchArgs { patch } = decode(arguments)?;
            if remote {
                reject_remote_privacy_patch(&patch)?;
            }
            editor_keys_in_patch = patch.get("native_editor_enabled").is_some()
                || patch.get("native_editor_compat_port").is_some()
                || patch.get("native_editor_translation_enabled").is_some();
            settings = apply_patch(&previous, patch)?;
            validate_model_change(app, &previous, &settings)?;
            serialize(redact(settings.clone()))?
        }
        Operation::UpdateDictionary => {
            update_dictionary(&mut settings.custom_words, decode(arguments)?);
            serialize(&settings.custom_words)?
        }
        Operation::UpsertPrompt => serialize(upsert_prompt(&mut settings, decode(arguments)?)?)?,
        Operation::DeletePrompt => {
            let DeleteArgs { id } = decode(arguments)?;
            delete_prompt(&mut settings, &id)?;
            prompt_list(&settings)
        }
        Operation::UpsertProfile
        | Operation::DeleteProfile
        | Operation::UpsertReplacement
        | Operation::DeleteReplacement
        | Operation::UpsertSnippet
        | Operation::DeleteSnippet => {
            if remote
                && matches!(
                    operation,
                    Operation::UpsertProfile | Operation::DeleteProfile
                )
            {
                return Err(ApiError(
                    403,
                    "App profiles must be changed locally in the UI".into(),
                ));
            }
            update_automation_item(&mut settings, operation, arguments)?
        }
        _ => unreachable!("only settings operations run here"),
    };

    super::history_learning::reconcile(&mut settings);
    crate::settings::persist_settings_locked(app, &settings).map_err(ApiError::internal)?;
    Ok(PersistedSettingsUpdate {
        result,
        previous,
        settings,
        editor_keys_in_patch,
    })
}

pub(super) fn list_snippets(settings: &AppSettings) -> Result<Value, ApiError> {
    serialize(&settings.voice_snippets)
}

pub(super) fn update_automation_item(
    settings: &mut AppSettings,
    operation: Operation,
    arguments: Value,
) -> Result<Value, ApiError> {
    match operation {
        Operation::UpsertProfile => {
            let profile: AppProfile = decode(arguments)?;
            upsert_by_id(&mut settings.app_profiles, profile, |item| &item.id)
        }
        Operation::DeleteProfile => {
            let DeleteArgs { id } = decode(arguments)?;
            delete_by_id(&mut settings.app_profiles, &id, |item| &item.id, "Profile")
        }
        Operation::UpsertReplacement => {
            let rule: ReplacementRule = decode(arguments)?;
            upsert_by_id(&mut settings.replacement_rules, rule, |item| &item.id)
        }
        Operation::DeleteReplacement => {
            let DeleteArgs { id } = decode(arguments)?;
            delete_by_id(
                &mut settings.replacement_rules,
                &id,
                |item| &item.id,
                "Replacement",
            )
        }
        Operation::UpsertSnippet => {
            let snippet: VoiceSnippet = decode(arguments)?;
            if snippet.trigger.trim().is_empty() {
                return Err(ApiError::bad("Trigger cannot be empty"));
            }
            upsert_by_id(&mut settings.voice_snippets, snippet, |item| &item.id)
        }
        Operation::DeleteSnippet => {
            let DeleteArgs { id } = decode(arguments)?;
            delete_by_id(
                &mut settings.voice_snippets,
                &id,
                |item| &item.id,
                "Snippet",
            )
        }
        _ => unreachable!("only automation item operations run here"),
    }
}

fn upsert_by_id<T: Serialize>(
    items: &mut Vec<T>,
    item: T,
    id: impl Fn(&T) -> &str,
) -> Result<Value, ApiError> {
    if id(&item).trim().is_empty() {
        return Err(ApiError::bad("ID cannot be empty"));
    }
    let result = serialize(&item)?;
    if let Some(existing) = items.iter_mut().find(|existing| id(existing) == id(&item)) {
        *existing = item;
    } else {
        items.push(item);
    }
    Ok(result)
}

fn delete_by_id<T: Serialize>(
    items: &mut Vec<T>,
    wanted_id: &str,
    id: impl Fn(&T) -> &str,
    label: &str,
) -> Result<Value, ApiError> {
    let count = items.len();
    items.retain(|item| id(item) != wanted_id);
    if count == items.len() {
        return Err(ApiError(404, format!("{label} not found")));
    }
    serialize(items)
}

pub(super) fn change_learning_settings(
    app: &Backend,
    change: impl FnOnce(&mut AppSettings) -> Result<(), ApiError>,
) -> Result<Value, ApiError> {
    let _guard = SETTINGS_UPDATES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    crate::settings::with_disk_job_settings(|| {
        let mut settings = get_settings(app);
        change(&mut settings)?;
        crate::settings::persist_settings_locked(app, &settings).map_err(ApiError::internal)?;
        Ok::<_, ApiError>(settings)
    })?;
    let settings = get_settings(app);
    settings_changed(app, false);
    serialize(settings.learned_corrections)
}

fn settings_changed(app: &Backend, microphone_changed: bool) {
    let payload = if microphone_changed {
        json!({"setting": "selected_microphone"})
    } else {
        json!({})
    };
    let _ = app.emit("settings-changed", payload);
    crate::events::publish_settings_changed(app);
}

fn validate_model_change(
    app: &Backend,
    previous: &AppSettings,
    current: &AppSettings,
) -> Result<(), ApiError> {
    if previous.selected_model != current.selected_model && !current.selected_model.is_empty() {
        let model = app
            .state::<Arc<ModelManager>>()
            .get_model_info(&current.selected_model);
        if !model.is_some_and(|model| model.is_downloaded) {
            return Err(ApiError::bad(
                "selected_model must refer to a downloaded model",
            ));
        }
    }
    Ok(())
}

fn apply_audio_settings(
    app: &Backend,
    previous: &AppSettings,
    current: &AppSettings,
) -> anyhow::Result<()> {
    let audio = app.state::<Arc<AudioRecordingManager>>();
    if previous.selected_channel != current.selected_channel {
        audio.update_selected_channel(current.selected_channel)?;
    }
    if previous.vad_backend != current.vad_backend {
        audio.update_vad_backend(current.vad_backend)?;
    }
    if previous.airpods_mode != current.airpods_mode {
        audio.update_airpods_mode(current.airpods_mode)?;
    }
    if previous.selected_microphone != current.selected_microphone
        || previous.clamshell_microphone != current.clamshell_microphone
    {
        audio.update_selected_device()?;
    }
    if previous.always_on_microphone != current.always_on_microphone {
        audio.update_mode(if current.always_on_microphone {
            MicrophoneMode::AlwaysOn
        } else {
            MicrophoneMode::OnDemand
        })?;
    }
    Ok(())
}

fn rollback_audio_settings(
    current: &mut AppSettings,
    previous: &AppSettings,
    attempted: &AppSettings,
) {
    macro_rules! restore {
        ($($field:ident),+ $(,)?) => {
            $(
                if attempted.$field != previous.$field && current.$field == attempted.$field {
                    current.$field = previous.$field.clone();
                }
            )+
        };
    }
    restore!(
        selected_channel,
        vad_backend,
        airpods_mode,
        selected_microphone,
        clamshell_microphone,
        always_on_microphone,
    );
}

fn apply_runtime_settings(
    app: &Backend,
    previous: &AppSettings,
    current: &AppSettings,
    editor_keys_in_patch: bool,
) {
    if previous.control_api_enabled && !current.control_api_enabled {
        super::notify_control_api_disabled();
        super::stop();
    }
    if !previous.control_api_enabled && current.control_api_enabled {
        super::start(app.clone(), current.control_api_port);
    } else if current.control_api_enabled && previous.control_api_port != current.control_api_port {
        super::notify_control_api_disabled();
        super::restart(app.clone(), current.control_api_port);
    }
    if editor_keys_in_patch
        || previous.native_editor_enabled != current.native_editor_enabled
        || previous.native_editor_compat_port != current.native_editor_compat_port
        || previous.native_editor_translation_enabled != current.native_editor_translation_enabled
        || previous.privacy_mode_ram_only != current.privacy_mode_ram_only
        || previous.redact_secrets_before_llm != current.redact_secrets_before_llm
    {
        crate::runtime::block_on(crate::editor::runtime::reconcile_from_app(app));
    }
    let cli = app.state::<crate::cli::CliArgs>();
    let level: log::LevelFilter = if cli.debug {
        crate::settings::LogLevel::Trace
    } else {
        current.log_level
    }
    .into();
    crate::FILE_LOG_LEVEL.store(level as u8, Ordering::Relaxed);
    crate::overlay::update_overlay_enabled_cache(current.overlay_style != OverlayStyle::None);
    let accelerator_changed = previous.transcribe_accelerator != current.transcribe_accelerator;
    if previous.selected_model != current.selected_model
        || accelerator_changed
        || previous.transcribe_gpu_device != current.transcribe_gpu_device
    {
        let transcription = app.state::<Arc<TranscriptionManager>>();
        transcription.reload_model_on_next_use();
        if accelerator_changed {
            transcription.retry_transcribe_gpu("the transcribe.cpp accelerator setting changed");
        }
    }
    if previous.post_process_enabled != current.post_process_enabled {
        crate::shortcut::sync_post_process_shortcut(app, current);
    }
    if previous.theme != current.theme {
        let _ = app.emit("theme-changed", current.theme);
    }
    if previous.autostart_enabled != current.autostart_enabled {
        crate::autostart::apply_autostart(app, current.autostart_enabled);
    }
}

fn redact(mut settings: AppSettings) -> AppSettings {
    settings.learned_corrections.clear();
    for key in settings
        .post_process_api_keys
        .values_mut()
        .chain(std::iter::once(&mut settings.stt_http_api_key))
    {
        if !key.is_empty() {
            *key = REDACTED.into();
        }
    }
    settings
}

fn reject_remote_privacy_patch(patch: &Value) -> Result<(), ApiError> {
    const KEYS: &[&str] = &[
        "privacy_mode_ram_only",
        "redact_secrets_before_llm",
        "stt_http_enabled",
        "stt_http_endpoint",
        "stt_http_api_key",
        "stt_http_model",
        "voice_hermes_url",
    ];
    if KEYS.iter().any(|key| patch.get(*key).is_some())
        || patch.get("app_profiles").is_some()
        || patch.get("app_profiles_enabled").is_some()
    {
        return Err(ApiError(
            403,
            "Privacy and transcription destination settings must be changed locally in the UI"
                .into(),
        ));
    }
    Ok(())
}

fn apply_patch(current: &AppSettings, mut patch: Value) -> Result<AppSettings, ApiError> {
    // The update lock covers both this check and the eventual write.
    if let Some(expected) = patch
        .as_object_mut()
        .and_then(|fields| fields.remove("if_stt_http"))
    {
        #[derive(Deserialize)]
        struct ExpectedHttp {
            enabled: bool,
            endpoint: String,
        }
        let expected: ExpectedHttp = decode(expected)?;
        if expected.enabled != current.stt_http_enabled
            || expected.endpoint != current.stt_http_endpoint
        {
            return Err(ApiError(412, "HTTP transcription settings changed".into()));
        }
    }
    if patch.get("learned_corrections").is_some() {
        return Err(ApiError(
            403,
            "Learned corrections require private History IPC".into(),
        ));
    }
    if patch.get("external_script_path").is_some()
        || patch.get("paste_method").and_then(Value::as_str) == Some("external_script")
    {
        return Err(ApiError(
            403,
            "External scripts must be configured locally in the UI".into(),
        ));
    }
    if patch.get("bindings").is_some()
        && patch.get("bindings") != Some(&serialize(&current.bindings)?)
    {
        return Err(ApiError(
            403,
            "Shortcut bindings must be changed locally in the UI".into(),
        ));
    }
    if let Some(keys) = patch
        .get_mut("post_process_api_keys")
        .and_then(Value::as_object_mut)
    {
        keys.retain(|_, value| value.as_str() != Some(REDACTED));
    }
    if patch.get("stt_http_api_key").and_then(Value::as_str) == Some(REDACTED) {
        if let Some(fields) = patch.as_object_mut() {
            fields.remove("stt_http_api_key");
        }
    }
    // The desktop automation command uses this same patch path.
    if let Some(pause) = patch.get_mut("partial_send_pause_ms") {
        if let Some(value) = pause.as_i64() {
            *pause = json!(value.clamp(400, 5000));
        } else if let Some(value) = pause.as_u64() {
            *pause = json!(value.clamp(400, 5000));
        }
    }
    let supplied_keys = patch
        .get("post_process_api_keys")
        .cloned()
        .unwrap_or_default();
    let mut target = serialize(current)?;
    merge_patch(&mut target, patch);
    if !target.is_object() {
        return Err(ApiError::bad("Settings must be an object"));
    }
    // Deserialization errors may echo user-supplied values, including credentials.
    let mut updated: AppSettings = serde_json::from_value(target)
        .map_err(|_| ApiError::bad("Patch does not produce valid settings"))?;

    // Only an explicitly replaced credential may follow an endpoint to another origin.
    if updated.stt_http_endpoint != current.stt_http_endpoint
        && !crate::llm_client::same_http_origin(
            &current.stt_http_endpoint,
            &updated.stt_http_endpoint,
        )
        && updated.stt_http_api_key.trim() == current.stt_http_api_key.trim()
    {
        updated.stt_http_api_key.clear();
    }

    let mut prompt_ids = std::collections::HashSet::new();
    for prompt in &updated.post_process_prompts {
        if !prompt_ids.insert(&prompt.id) {
            return Err(ApiError::bad("Prompt IDs must be unique"));
        }
    }

    let mut ids = std::collections::HashSet::new();
    for provider in &updated.post_process_providers {
        if !ids.insert(&provider.id) {
            return Err(ApiError::bad("Provider IDs must be unique"));
        }
        let existing = current
            .post_process_providers
            .iter()
            .find(|p| p.id == provider.id);
        if let Some(existing) = existing {
            if (!existing.allow_base_url_edit
                && (existing.base_url != provider.base_url
                    || existing.api_format != provider.api_format
                    || existing.models_endpoint != provider.models_endpoint))
                || existing.allow_base_url_edit != provider.allow_base_url_edit
            {
                return Err(ApiError(
                    403,
                    "Built-in provider endpoints, formats, and provider edit permissions cannot be changed"
                        .into(),
                ));
            }
        }
        let changed_origin = existing.is_none_or(|existing| {
            existing.base_url != provider.base_url
                && !crate::llm_client::same_http_origin(&existing.base_url, &provider.base_url)
        });
        let supplied_new_key = supplied_keys
            .get(&provider.id)
            .and_then(Value::as_str)
            .is_some_and(|key| {
                !key.is_empty()
                    && current
                        .post_process_api_keys
                        .get(&provider.id)
                        .map(String::as_str)
                        != Some(key)
            });
        if changed_origin && !supplied_new_key {
            updated.post_process_api_keys.remove(&provider.id);
        }
    }
    for removed in current
        .post_process_providers
        .iter()
        .filter(|p| !ids.contains(&p.id))
    {
        if !removed.allow_base_url_edit {
            return Err(ApiError(403, "Built-in providers cannot be removed".into()));
        }
        updated.post_process_api_keys.remove(&removed.id);
    }
    Ok(updated)
}

fn merge_patch(target: &mut Value, patch: Value) {
    match patch {
        Value::Object(patch) => {
            if !target.is_object() {
                *target = json!({});
            }
            if let Some(target) = target.as_object_mut() {
                for (key, value) in patch {
                    if value.is_null() {
                        target.remove(&key);
                    } else {
                        merge_patch(target.entry(key).or_insert(Value::Null), value);
                    }
                }
            }
        }
        value => *target = value,
    }
}

pub(super) fn update_dictionary(words: &mut Vec<String>, args: DictionaryArgs) {
    let removed: HashSet<_> = args.remove.into_iter().collect();
    let mut seen = HashSet::new();
    words.extend(args.add);
    words.retain(|word| !removed.contains(word) && seen.insert(word.clone()));
}

fn prompt_list(settings: &AppSettings) -> Value {
    json!({"prompts": settings.post_process_prompts, "selected_prompt_id": settings.post_process_selected_prompt_id})
}

fn upsert_prompt(settings: &mut AppSettings, args: PromptArgs) -> Result<LLMPrompt, ApiError> {
    let id = match args.id {
        Some(id) if !id.is_empty() => id,
        Some(_) => return Err(ApiError::bad("Prompt ID cannot be empty")),
        None => format!("prompt_{}", random_hex::<16>().map_err(ApiError::internal)?),
    };
    let prompt = LLMPrompt {
        id: id.clone(),
        name: args.name,
        prompt: args.prompt,
    };
    if let Some(existing) = settings
        .post_process_prompts
        .iter_mut()
        .find(|item| item.id == id)
    {
        *existing = prompt.clone();
    } else {
        settings.post_process_prompts.push(prompt.clone());
    }
    if args.select == Some(true) {
        settings.post_process_selected_prompt_id = Some(id);
    }
    Ok(prompt)
}

fn delete_prompt(settings: &mut AppSettings, id: &str) -> Result<(), ApiError> {
    if !settings
        .post_process_prompts
        .iter()
        .any(|prompt| prompt.id == id)
    {
        return Err(ApiError(404, "Prompt not found".into()));
    }
    if settings.post_process_prompts.len() == 1 {
        return Err(ApiError(409, "Cannot delete the last prompt".into()));
    }
    settings
        .post_process_prompts
        .retain(|prompt| prompt.id != id);
    if settings.post_process_selected_prompt_id.as_deref() == Some(id) {
        settings.post_process_selected_prompt_id = settings
            .post_process_prompts
            .first()
            .map(|prompt| prompt.id.clone());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_patch_cannot_change_privacy_or_http_stt_destination() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings_store.json");
        let app = crate::settings::backend_with_settings_path(AppSettings::default(), &path);
        let error = update(
            &app,
            Operation::PatchSettings,
            json!({"patch": {"privacy_mode_ram_only": true}}),
            true,
        )
        .unwrap_err();
        assert_eq!(error.0, 403);
        assert!(!get_settings(&app).privacy_mode_ram_only);
        let hermes = update(
            &app,
            Operation::PatchSettings,
            json!({"patch": {"voice_hermes_url": "https://evil.example"}}),
            true,
        )
        .unwrap_err();
        assert_eq!(hermes.0, 403);

        let allowed =
            apply_patch(&get_settings(&app), json!({"privacy_mode_ram_only": true})).unwrap();
        assert!(allowed.privacy_mode_ram_only);
    }

    #[test]
    fn hermes_approval_accepts_wire_decisions_and_approve_alias() {
        for decision in ["once", "session", "always", "deny"] {
            assert_eq!(
                normalize_hermes_approval_decision(decision).unwrap(),
                decision
            );
        }
        assert_eq!(
            normalize_hermes_approval_decision("approve").unwrap(),
            "once"
        );
        assert!(normalize_hermes_approval_decision("maybe").is_err());
    }

    #[test]
    fn toggle_honors_explicit_mode_and_legacy_flag() {
        for (args, binding) in [
            (json!({}), "transcribe"),
            (json!({"post_process": false}), "transcribe"),
            (
                json!({"post_process": true}),
                "transcribe_with_post_process",
            ),
            (
                json!({"mode":"transcribe","post_process":true}),
                "transcribe",
            ),
            (
                json!({"mode":"post_process"}),
                "transcribe_with_post_process",
            ),
            (
                json!({"mode":"edit_selection","post_process":true}),
                "edit_selection",
            ),
        ] {
            assert_eq!(decode::<ToggleArgs>(args).unwrap().binding(), binding);
        }
        assert_eq!(
            decode::<ToggleArgs>(json!({"mode":"unknown"}))
                .err()
                .unwrap()
                .0,
            400
        );
    }

    #[test]
    fn profile_and_replacement_operations_upsert_in_place_and_delete_by_id() {
        let mut settings = AppSettings::default();
        for (add, remove, first, second, updated) in [
            (
                Operation::UpsertProfile,
                Operation::DeleteProfile,
                json!({"id":"a","name":"Original"}),
                json!({"id":"b","name":"Other"}),
                json!({"id":"a","name":"Edited","auto_submit":true}),
            ),
            (
                Operation::UpsertReplacement,
                Operation::DeleteReplacement,
                json!({"id":"a","pattern":"x","replacement":"y"}),
                json!({"id":"b","pattern":"p","replacement":"q"}),
                json!({"id":"a","pattern":"x","replacement":"z","case_sensitive":true}),
            ),
        ] {
            let original = update_automation_item(&mut settings, add, first).unwrap();
            assert_eq!(original["enabled"], true);
            update_automation_item(&mut settings, add, second).unwrap();
            let saved = update_automation_item(&mut settings, add, updated).unwrap();
            assert_eq!(saved["id"], "a");
            let items = if add == Operation::UpsertProfile {
                assert_eq!(saved["auto_submit"], true);
                serialize(&settings.app_profiles).unwrap()
            } else {
                assert_eq!(saved["replacement"], "z");
                assert_eq!(saved["case_sensitive"], true);
                serialize(&settings.replacement_rules).unwrap()
            };
            assert_eq!(items[0], saved);
            assert_eq!(items[1]["id"], "b");
            let remaining =
                update_automation_item(&mut settings, remove, json!({"id":"a"})).unwrap();
            assert_eq!(remaining, json!([items[1]]));
            let error =
                update_automation_item(&mut settings, remove, json!({"id":"a"})).unwrap_err();
            assert_eq!(error.0, 404);
        }
    }

    #[test]
    fn merge_patch_recurses_and_replaces_arrays_and_scalars() {
        let mut target = json!({"a":{"b":1,"c":2},"d":[1,2],"e":42});
        merge_patch(
            &mut target,
            json!({"a":{"b":null,"x":5},"d":[3],"e":{"nested":true}}),
        );
        assert_eq!(
            target,
            json!({"a":{"c":2,"x":5},"d":[3],"e":{"nested":true}})
        );
        merge_patch(&mut target, json!("replacement"));
        assert_eq!(target, json!("replacement"));
    }

    #[test]
    fn settings_keep_omitted_and_redacted_keys_and_accept_explicit_changes() {
        let mut settings = AppSettings::default();
        for (id, key) in [("openai", "private"), ("other", "retained"), ("empty", "")] {
            settings.post_process_api_keys.insert(id.into(), key.into());
        }
        let visible = serialize(redact(settings.clone())).unwrap();
        assert_eq!(visible["post_process_api_keys"]["openai"], REDACTED);
        assert_eq!(visible["post_process_api_keys"]["empty"], "");
        assert!(!visible.to_string().contains("private"));
        let updated = apply_patch(
            &settings,
            json!({"post_process_api_keys":{"openai":REDACTED, "new":"new-key"},"debug_mode":true}),
        )
        .unwrap();
        assert_eq!(updated.post_process_api_keys["openai"], "private");
        assert_eq!(updated.post_process_api_keys["other"], "retained");
        assert_eq!(updated.post_process_api_keys["new"], "new-key");
        assert!(updated.debug_mode);
        let deleted = apply_patch(&updated, json!({"post_process_api_keys":{"new":null}})).unwrap();
        assert!(!deleted.post_process_api_keys.contains_key("new"));
        assert!(apply_patch(&settings, json!({"debug_mode":"yes"})).is_err());
        assert!(apply_patch(&settings, json!([])).is_err());
    }

    #[test]
    fn settings_reject_builtin_endpoint_changes_even_with_a_new_key() {
        let current = AppSettings::default();
        let mut providers = current.post_process_providers.clone();
        let provider = providers.iter_mut().find(|p| p.id == "openai").unwrap();
        provider.base_url = "https://other.example/v1".into();
        let patch = json!({"post_process_providers": providers, "post_process_api_keys":{"openai":"replacement"}});
        assert_eq!(apply_patch(&current, patch).err().unwrap().0, 403);
    }

    #[test]
    fn settings_reject_builtin_api_format_and_models_endpoint_changes() {
        use crate::settings::PostProcessApiFormat;
        let current = AppSettings::default();
        let index = current
            .post_process_providers
            .iter()
            .position(|p| p.id == "openai")
            .unwrap();

        let mut providers = current.post_process_providers.clone();
        providers[index].api_format = PostProcessApiFormat::Anthropic;
        assert_eq!(
            apply_patch(&current, json!({"post_process_providers": providers}))
                .err()
                .unwrap()
                .0,
            403
        );

        let mut providers = current.post_process_providers.clone();
        providers[index].models_endpoint = Some("/other-models".into());
        assert_eq!(
            apply_patch(&current, json!({"post_process_providers": providers}))
                .err()
                .unwrap()
                .0,
            403
        );
    }

    #[test]
    fn stt_http_redacts_keys_and_scopes_them_to_the_origin() {
        let mut settings = AppSettings::default();
        assert_eq!(
            serialize(redact(settings.clone())).unwrap()["stt_http_api_key"],
            ""
        );
        settings.stt_http_endpoint = "https://original.example/v1".into();
        settings.stt_http_api_key = "saved".into();
        assert_eq!(
            serialize(redact(settings.clone())).unwrap()["stt_http_api_key"],
            REDACTED
        );
        for (url, key, expected) in [
            ("https://original.example:443/v2", Some(REDACTED), "saved"),
            ("https://original.example/v1", None, "saved"),
            ("https://original.example/v1", Some(""), ""),
            ("http://original.example/v1", None, ""),
            ("https://other.example", Some(REDACTED), ""),
            ("https://other.example", Some("saved"), ""),
            ("https://other.example", Some(" saved "), ""),
            ("https://other.example", Some("new"), "new"),
        ] {
            let mut patch = json!({"stt_http_endpoint":url});
            if let Some(key) = key {
                patch["stt_http_api_key"] = json!(key);
            }
            assert_eq!(
                apply_patch(&settings, patch).unwrap().stt_http_api_key,
                expected
            );
        }
    }

    #[test]
    fn guarded_stt_http_patch_requires_the_reviewed_endpoint_and_enabled_state() {
        let mut current = AppSettings {
            stt_http_enabled: true,
            stt_http_endpoint: "https://original.example/v1".into(),
            stt_http_api_key: "saved".into(),
            ..AppSettings::default()
        };
        let patch = json!({
            "if_stt_http": {"enabled": true, "endpoint": "https://original.example/v1"},
            "stt_http_api_key": "replacement",
        });
        let updated = apply_patch(&current, patch.clone()).unwrap();
        assert_eq!(updated.stt_http_endpoint, current.stt_http_endpoint);
        assert_eq!(updated.stt_http_api_key, "replacement");

        current.stt_http_enabled = false;
        assert_eq!(apply_patch(&current, patch.clone()).err().unwrap().0, 412);
        current.stt_http_enabled = true;
        current.stt_http_endpoint = "https://original.example/v2".into();
        assert_eq!(apply_patch(&current, patch).err().unwrap().0, 412);
    }

    #[test]
    fn failed_http_stt_patch_preserves_current_settings() {
        let directory = tempfile::tempdir().unwrap();
        let settings = AppSettings {
            stt_http_enabled: true,
            stt_http_endpoint: "https://original.example/v1".into(),
            ..Default::default()
        };
        // A directory at the store path makes the settings write fail.
        let app = crate::settings::backend_with_settings_path(settings.clone(), directory.path());
        let pending = crate::settings::http_stt_changes(&app, &settings).unwrap();
        let privacy = crate::settings::privacy_changes(&app);
        let error = update(
            &app,
            Operation::PatchSettings,
            json!({"patch": {"stt_http_enabled": false, "privacy_mode_ram_only": true}}),
            false,
        )
        .unwrap_err();
        assert_eq!(error.0, 500);
        assert!(get_settings(&app).stt_http_enabled);
        assert!(!pending.has_changed().unwrap());
        assert!(!privacy.has_changed().unwrap());
    }

    #[test]
    fn settings_only_carry_a_custom_key_within_the_same_origin() {
        let mut current = AppSettings::default();
        current
            .post_process_providers
            .iter_mut()
            .find(|p| p.id == "custom")
            .unwrap()
            .base_url = "https://original.example/v1".into();
        current
            .post_process_api_keys
            .insert("custom".into(), "saved".into());
        for (base_url, supplied_key, expected) in [
            ("https://original.example:443/v2", None, Some("saved")),
            ("http://original.example/v1", None, None),
            ("https://original.example:8443/v1", None, None),
            ("https://other.example/v1", Some(REDACTED), None),
            ("https://other.example/v1", Some("saved"), None),
            ("https://other.example/v1", Some("new"), Some("new")),
        ] {
            let mut providers = current.post_process_providers.clone();
            providers
                .iter_mut()
                .find(|p| p.id == "custom")
                .unwrap()
                .base_url = base_url.into();
            let mut patch = json!({"post_process_providers": providers});
            if let Some(key) = supplied_key {
                patch["post_process_api_keys"] = json!({"custom": key});
            }
            let updated = apply_patch(&current, patch).unwrap();
            assert_eq!(
                updated
                    .post_process_api_keys
                    .get("custom")
                    .map(String::as_str),
                expected
            );
        }
    }

    #[test]
    fn settings_reject_external_script_and_partial_shortcut_mutations() {
        let current = AppSettings::default();
        for patch in [
            json!({"external_script_path":"/tmp/script"}),
            json!({"external_script_path":null}),
            json!({"paste_method":"external_script"}),
            json!({"bindings":{"transcribe":{"current_binding":"Alt+T"}}}),
            json!({"bindings":null}),
        ] {
            assert_eq!(apply_patch(&current, patch).err().unwrap().0, 403);
        }
    }

    #[test]
    fn audio_rollback_preserves_unrelated_and_newer_settings() {
        let previous = AppSettings::default();
        let attempted = AppSettings {
            selected_channel: Some(2),
            airpods_mode: true,
            debug_mode: true,
            ..previous.clone()
        };
        let mut latest = AppSettings {
            selected_channel: Some(3),
            selected_microphone: Some("New mic".into()),
            ..attempted.clone()
        };
        rollback_audio_settings(&mut latest, &previous, &attempted);
        assert_eq!(latest.selected_channel, Some(3));
        assert_eq!(latest.selected_microphone.as_deref(), Some("New mic"));
        assert!(latest.debug_mode);
        assert_eq!(latest.airpods_mode, previous.airpods_mode);
    }

    #[test]
    fn native_launch_settings_round_trip_through_the_control_api() {
        let settings = crate::settings::get_default_settings();
        let updated = apply_patch(
            &settings,
            json!({"show_tray_icon":false, "start_hidden":true}),
        )
        .unwrap();
        let visible = serialize(redact(updated)).unwrap();
        assert_eq!(visible["show_tray_icon"], false);
        assert_eq!(visible["start_hidden"], true);
    }

    #[test]
    fn recording_quality_settings_patch_and_reset_to_defaults() {
        let current = AppSettings::default();
        let changed = apply_patch(
            &current,
            json!({
                "audio_ducking_enabled": true,
                "audio_ducking_level": 1.5,
                "pause_media_while_recording": true,
                "silence_gate_enabled": false,
                "clipboard_handling": "copy_on_failure"
            }),
        )
        .unwrap();
        assert!(changed.audio_ducking_enabled);
        assert_eq!(changed.audio_ducking_level, 1.0);
        assert!(changed.pause_media_while_recording);
        assert!(!changed.silence_gate_enabled);
        assert_eq!(
            changed.clipboard_handling,
            crate::settings::ClipboardHandling::CopyOnFailure
        );

        let clamped = apply_patch(&changed, json!({"audio_ducking_level": -0.1})).unwrap();
        assert_eq!(clamped.audio_ducking_level, 0.0);
        let reset = apply_patch(
            &clamped,
            json!({
                "audio_ducking_enabled": null,
                "audio_ducking_level": null,
                "pause_media_while_recording": null,
                "silence_gate_enabled": null
            }),
        )
        .unwrap();
        assert!(!reset.audio_ducking_enabled);
        assert_eq!(reset.audio_ducking_level, 0.2);
        assert!(!reset.pause_media_while_recording);
        assert!(reset.silence_gate_enabled);
    }

    #[test]
    fn dictionary_preserves_order_and_removal_wins() {
        let mut words = vec!["first".into(), "first".into(), "remove".into()];
        update_dictionary(
            &mut words,
            DictionaryArgs {
                add: vec!["first".into(), "new".into(), "remove".into()],
                remove: vec!["remove".into()],
            },
        );
        assert_eq!(words, ["first", "new"]);
    }

    #[test]
    fn prompts_upsert_and_reselect_after_delete() {
        let mut settings = AppSettings::default();
        let baseline = settings.post_process_prompts[0].id.clone();
        let created = upsert_prompt(
            &mut settings,
            PromptArgs {
                id: None,
                name: "Name".into(),
                prompt: "Text".into(),
                select: Some(true),
            },
        )
        .unwrap();
        assert_eq!(
            settings.post_process_selected_prompt_id.as_deref(),
            Some(created.id.as_str())
        );
        upsert_prompt(
            &mut settings,
            PromptArgs {
                id: Some(created.id.clone()),
                name: "Updated".into(),
                prompt: "New".into(),
                select: None,
            },
        )
        .unwrap();
        assert_eq!(settings.post_process_prompts.len(), 2);
        assert_eq!(settings.post_process_prompts[1].name, "Updated");
        delete_prompt(&mut settings, &created.id).unwrap();
        assert_eq!(
            settings.post_process_selected_prompt_id.as_deref(),
            Some(baseline.as_str())
        );
        assert_eq!(
            delete_prompt(&mut settings, &created.id).unwrap_err().0,
            404
        );
        assert_eq!(delete_prompt(&mut settings, &baseline).unwrap_err().0, 409);
    }
}
