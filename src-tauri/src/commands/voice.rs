use std::sync::Arc;

use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Emitter, Manager};

use crate::settings::{get_settings, write_settings};
use crate::voice::{
    archive::VoiceSessionRecordSummary,
    convo::DelegatedTaskRecord,
    hermes_bridge::{resolve_hermes_connection, HermesBridge, HermesHealthStatus, HermesMode},
    t3_bridge::{resolve_t3_connection, T3Bridge},
    AecMode, ConversationMode, SpeakRequest, StartConversationRequest, TtsManager,
    VoiceConversationManager, VoiceSessionManager,
};

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct VoiceTaskDto {
    pub task_id: String,
    pub label: String,
    pub child_thread_id: Option<String>,
    pub work_state: String,
    pub summary: Option<String>,
    pub announced: bool,
    pub progress: Option<String>,
    pub pending_approval: Option<VoiceApprovalDto>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct VoiceApprovalDto {
    pub description: String,
    pub command: Option<String>,
    pub choices: Vec<String>,
    pub request_id: Option<String>,
}

impl From<DelegatedTaskRecord> for VoiceTaskDto {
    fn from(record: DelegatedTaskRecord) -> Self {
        Self {
            task_id: record.task_id,
            label: record.label,
            child_thread_id: record.child_thread_id,
            work_state: record.work_state,
            summary: record.summary,
            announced: record.announced,
            progress: record.progress,
            pending_approval: record.pending_approval.map(|approval| VoiceApprovalDto {
                description: approval.description,
                command: approval.command,
                choices: approval.choices,
                request_id: approval.request_id,
            }),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct VoiceT3ThreadDto {
    pub id: String,
    pub title: String,
    pub project: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct VoiceDiagramDto {
    pub id: String,
    pub title: String,
    pub mermaid: String,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct VoiceTranscriptItemDto {
    pub id: u64,
    pub role: String,
    pub content: String,
    pub interrupted: bool,
    pub tools_used: Vec<String>,
    pub timestamp_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct VoiceUiState {
    pub active: bool,
    pub active_microphone: Option<String>,
    pub input_level: f32,
    pub conversation_state: String,
    pub mode: String,
    pub turn_count: u32,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub t3_thread_id: Option<String>,
    pub hermes_mode: HermesMode,
    pub hermes_connected: bool,
    pub saved_hermes_mode: HermesMode,
    pub saved_hermes_url: Option<String>,
    pub saved_mode: String,
    pub saved_aec_mode: String,
    pub saved_t3_thread_id: Option<String>,
    pub saved_provider_id: Option<String>,
    pub saved_model: Option<String>,
    pub saved_workspace_path: Option<String>,
    pub tts_state: String,
    pub tts_speaking: bool,
    pub piper_available: bool,
    pub tts_model_path: Option<String>,
    pub plan_title: String,
    pub plan_goal: String,
    pub plan_markdown: String,
    pub handoff_markdown: String,
    pub plan_path: Option<String>,
    pub tasks: Vec<VoiceTaskDto>,
    pub diagrams: Vec<VoiceDiagramDto>,
    pub transcript: Vec<VoiceTranscriptItemDto>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Type)]
pub struct VoiceStartArgs {
    pub hermes_mode: Option<HermesMode>,
    pub hermes_url: Option<String>,
    pub mode: Option<String>,
    pub t3_thread_id: Option<String>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub workspace_path: Option<String>,
    pub plan_path: Option<String>,
    pub plan_title: Option<String>,
    pub aec_mode: Option<String>,
}

#[derive(Clone, Debug, Serialize, Type)]
pub struct VoiceInputStatus {
    pub active_microphone: Option<String>,
    pub input_level: f32,
}

#[tauri::command]
#[specta::specta]
pub fn voice_get_input_status(app: AppHandle) -> Result<VoiceInputStatus, String> {
    let session = app
        .try_state::<Arc<VoiceSessionManager>>()
        .ok_or_else(|| "Voice session manager unavailable".to_string())?;
    let status = session.status();
    Ok(VoiceInputStatus {
        active_microphone: status.active_microphone,
        input_level: status.input_level,
    })
}

fn build_ui_state(app: &AppHandle) -> Result<VoiceUiState, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    let tts = app
        .try_state::<Arc<TtsManager>>()
        .ok_or_else(|| "TTS manager unavailable".to_string())?;

    let status = convo.status();
    let tts_status = tts.status();
    let input_status = voice_get_input_status(app.clone())?;
    let (plan_path, plan, plan_markdown) = convo.get_plan();
    let handoff_markdown = convo.format_handoff_markdown();
    let diagrams = convo
        .list_diagrams()
        .into_iter()
        .map(|d| VoiceDiagramDto {
            id: d.id,
            title: d.title,
            mermaid: d.mermaid,
            updated_at_ms: d.updated_at_ms,
        })
        .collect();
    let transcript = convo
        .list_transcript()
        .into_iter()
        .map(|t| VoiceTranscriptItemDto {
            id: t.id,
            role: t.role,
            content: t.content,
            interrupted: t.interrupted,
            tools_used: t.tools_used,
            timestamp_ms: t.timestamp_ms,
        })
        .collect();
    let tasks = convo
        .list_delegated_tasks()
        .into_iter()
        .map(VoiceTaskDto::from)
        .collect();

    let conversation_state = serde_json::to_value(status.state)
        .ok()
        .and_then(|v| v.as_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| "off".to_string());
    let mode = serde_json::to_value(status.mode)
        .ok()
        .and_then(|v| v.as_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| "brainstorm".to_string());
    let tts_state = serde_json::to_value(tts_status.state)
        .ok()
        .and_then(|v| v.as_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| "idle".to_string());
    let settings = get_settings(app);
    let saved_mode = serde_json::to_value(settings.voice_mode_kind.unwrap_or_default())
        .ok()
        .and_then(|v| v.as_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| "brainstorm".to_string());
    let saved_aec_mode = serde_json::to_value(settings.voice_aec_mode)
        .ok()
        .and_then(|v| v.as_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| "web_rtc_aec3".to_string());

    Ok(VoiceUiState {
        active: status.active,
        active_microphone: input_status.active_microphone,
        input_level: input_status.input_level,
        conversation_state,
        mode,
        turn_count: status.turn_count as u32,
        provider_id: status.provider_id,
        model: status.model,
        t3_thread_id: status.t3_thread_id,
        hermes_mode: status.hermes_mode,
        hermes_connected: status.hermes_connected,
        saved_hermes_mode: settings.voice_hermes_mode,
        saved_hermes_url: settings.voice_hermes_url,
        saved_mode,
        saved_aec_mode,
        saved_t3_thread_id: settings.voice_t3_thread_id,
        saved_provider_id: settings.voice_llm_provider_id,
        saved_model: settings.voice_llm_model,
        saved_workspace_path: settings.voice_workspace_path,
        tts_state,
        tts_speaking: tts_status.speaking,
        piper_available: tts_status.piper_available,
        tts_model_path: tts_status.model_path,
        plan_title: plan.title,
        plan_goal: plan.goal,
        plan_markdown,
        handoff_markdown,
        plan_path,
        tasks,
        diagrams,
        transcript,
        last_error: status.last_error.or(tts_status.last_error),
    })
}

fn parse_mode(raw: Option<&str>) -> Option<ConversationMode> {
    match raw.map(str::trim) {
        Some("brainstorm") => Some(ConversationMode::Brainstorm),
        Some("pair_programming") => Some(ConversationMode::PairProgramming),
        Some("background_companion") => Some(ConversationMode::BackgroundCompanion),
        _ => None,
    }
}

fn parse_aec_mode(raw: Option<&str>) -> Option<AecMode> {
    match raw.map(str::trim) {
        Some("web_rtc_aec3") => Some(AecMode::WebRtcAec3),
        Some("bypass") => Some(AecMode::Bypass),
        _ => None,
    }
}

#[tauri::command]
#[specta::specta]
pub fn voice_get_state(app: AppHandle) -> Result<VoiceUiState, String> {
    build_ui_state(&app)
}

#[tauri::command]
#[specta::specta]
pub async fn voice_start_conversation(
    app: AppHandle,
    args: VoiceStartArgs,
) -> Result<VoiceUiState, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;

    let parsed_mode = parse_mode(args.mode.as_deref());
    let parsed_aec_mode = parse_aec_mode(args.aec_mode.as_deref());
    let t3_thread_id = args
        .t3_thread_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let provider_id = args
        .provider_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let model = args
        .model
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let workspace_path = args
        .workspace_path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let request = StartConversationRequest {
        mode: parsed_mode,
        hermes_mode: args.hermes_mode,
        hermes_url: args.hermes_url.clone(),
        t3_thread_id: t3_thread_id.clone(),
        provider_id: provider_id.clone(),
        model: model.clone(),
        workspace_path: workspace_path.clone(),
        plan_path: args.plan_path.filter(|s| !s.trim().is_empty()),
        plan_title: args.plan_title.filter(|s| !s.trim().is_empty()),
        aec_mode: parsed_aec_mode,
        ..Default::default()
    };
    convo.inner().start(request).await?;

    let mut settings = get_settings(&app);
    settings.voice_mode_kind = parsed_mode;
    save_voice_mode_defaults(&mut settings, args.hermes_mode, args.hermes_url);
    if let Some(aec) = parsed_aec_mode {
        settings.voice_aec_mode = aec;
    }
    settings.voice_t3_thread_id = t3_thread_id;
    settings.voice_llm_provider_id = provider_id;
    settings.voice_llm_model = model;
    settings.voice_workspace_path = workspace_path;
    write_settings(&app, settings);

    build_ui_state(&app)
}

fn save_voice_mode_defaults(
    settings: &mut crate::settings::AppSettings,
    hermes_mode: Option<HermesMode>,
    hermes_url: Option<String>,
) {
    if let Some(mode) = hermes_mode {
        settings.voice_hermes_mode = mode;
    }
    if let Some(url) = hermes_url {
        let url = url.trim();
        settings.voice_hermes_url = (!url.is_empty()).then(|| url.to_owned());
    }
}

#[tauri::command]
#[specta::specta]
pub async fn voice_check_hermes_status(
    app: AppHandle,
    hermes_url: Option<String>,
) -> HermesHealthStatus {
    let settings = get_settings(&app);
    let url = hermes_url
        .as_deref()
        .or(settings.voice_hermes_url.as_deref());
    match resolve_hermes_connection(url, None).and_then(HermesBridge::new) {
        Ok(bridge) => bridge.check_connection().await,
        Err(error) => HermesHealthStatus {
            ok: false,
            version: None,
            error: Some(error),
        },
    }
}

#[tauri::command]
#[specta::specta]
pub fn voice_stop_conversation(app: AppHandle) -> Result<VoiceUiState, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    convo.stop();
    build_ui_state(&app)
}

#[tauri::command]
#[specta::specta]
pub fn voice_send_turn(app: AppHandle, text: String) -> Result<VoiceUiState, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    convo.send_text_turn(text)?;
    build_ui_state(&app)
}

#[tauri::command]
#[specta::specta]
pub fn voice_speak_test(app: AppHandle, text: String) -> Result<(), String> {
    let tts = app
        .try_state::<Arc<TtsManager>>()
        .ok_or_else(|| "TTS manager unavailable".to_string())?;
    tts.speak(SpeakRequest {
        text,
        interrupt: true,
        max_sentences: None,
        length_scale: None,
        model_path: None,
    })?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn voice_stop_speaking(app: AppHandle) -> Result<(), String> {
    let tts = app
        .try_state::<Arc<TtsManager>>()
        .ok_or_else(|| "TTS manager unavailable".to_string())?;
    tts.stop_now("ui_stop");
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub fn voice_pause_conversation(app: AppHandle) -> Result<VoiceUiState, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    convo.pause();
    build_ui_state(&app)
}

#[tauri::command]
#[specta::specta]
pub fn voice_resume_conversation(app: AppHandle) -> Result<VoiceUiState, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    convo.resume();
    build_ui_state(&app)
}

#[tauri::command]
#[specta::specta]
pub fn voice_open_main_window(app: AppHandle) {
    crate::show_main_window(&app);
    let _ = app.emit("navigate-voice-mode", ());
}

#[tauri::command]
#[specta::specta]
pub async fn voice_send_plan_to_t3(
    app: AppHandle,
    thread_id: Option<String>,
) -> Result<String, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    convo.send_plan_to_t3(thread_id).await
}

#[tauri::command]
#[specta::specta]
pub async fn voice_save_session_record(
    app: AppHandle,
) -> Result<VoiceSessionRecordSummary, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or("Voice conversation manager unavailable")?;
    let convo = Arc::clone(convo.inner());
    tokio::task::spawn_blocking(move || convo.save_current_session_record())
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
#[specta::specta]
pub async fn voice_list_session_records(
    app: AppHandle,
    limit: Option<usize>,
) -> Result<Vec<VoiceSessionRecordSummary>, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or("Voice conversation manager unavailable")?;
    let convo = Arc::clone(convo.inner());
    tokio::task::spawn_blocking(move || {
        convo.list_session_records(limit.unwrap_or(5).clamp(1, 100))
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
#[specta::specta]
pub async fn voice_promote_session_record(
    app: AppHandle,
    record_id: Option<String>,
    target: String,
) -> Result<VoiceTaskDto, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or("Voice conversation manager unavailable")?;
    convo
        .promote_session_record(record_id.as_deref(), &target)
        .await
        .map(Into::into)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type)]
pub struct VoiceOverlayPosition {
    pub x: f64,
    pub y: f64,
}

#[tauri::command]
#[specta::specta]
pub fn voice_get_overlay_position(app: AppHandle) -> Option<VoiceOverlayPosition> {
    crate::overlay::get_voice_overlay_position(&app).map(|(x, y)| VoiceOverlayPosition { x, y })
}

#[tauri::command]
#[specta::specta]
pub fn voice_move_overlay(app: AppHandle, x: f64, y: f64) {
    crate::overlay::move_voice_overlay(&app, x, y);
}

#[tauri::command]
#[specta::specta]
pub fn voice_reset_overlay_position(app: AppHandle) {
    crate::overlay::reset_voice_overlay_position(&app);
}

#[tauri::command]
#[specta::specta]
pub async fn voice_list_t3_threads(limit: Option<u32>) -> Result<Vec<VoiceT3ThreadDto>, String> {
    let conn = resolve_t3_connection(None, None)?;
    let bridge = T3Bridge::new(conn)?;
    let raw = bridge
        .list_threads(limit.unwrap_or(15).clamp(1, 50) as usize)
        .await?;
    let threads = raw
        .get("threads")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    Ok(threads
        .into_iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .or_else(|| item.get("threadId"))
                .and_then(|v| v.as_str())?
                .to_string();
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Untitled thread")
                .to_string();
            let project = item
                .get("projectTitle")
                .or_else(|| item.get("project"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            Some(VoiceT3ThreadDto { id, title, project })
        })
        .collect())
}

#[tauri::command]
#[specta::specta]
pub async fn voice_delegate_task(
    app: AppHandle,
    task: String,
    label: Option<String>,
    isolation: Option<String>,
) -> Result<VoiceTaskDto, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    let record = convo.delegate_task(task, label, isolation).await?;
    Ok(record.into())
}

#[tauri::command]
#[specta::specta]
pub async fn voice_steer_hermes_task(
    app: AppHandle,
    task_id: Option<String>,
    instruction: String,
) -> Result<(), String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    convo
        .steer_hermes_task(task_id.as_deref(), &instruction)
        .await
}

#[tauri::command]
#[specta::specta]
pub async fn voice_approve_hermes_task(
    app: AppHandle,
    task_id: Option<String>,
    decision: String,
    request_id: Option<String>,
) -> Result<(), String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    convo
        .approve_hermes_task(task_id.as_deref(), &decision, request_id.as_deref())
        .await
}

#[tauri::command]
#[specta::specta]
pub async fn voice_cancel_task(app: AppHandle, task_id: String) -> Result<(), String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    convo.cancel_delegated_task(&task_id).await
}
