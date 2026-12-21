use std::sync::Arc;

use crate::runtime::Backend as EngineContext;
use serde::{Deserialize, Serialize};

use crate::settings::get_settings;
use crate::voice::{
    archive::VoiceSessionRecordSummary,
    convo::DelegatedTaskRecord,
    hermes_bridge::{resolve_hermes_connection, HermesBridge, HermesHealthStatus, HermesMode},
    TtsManager, VoiceConversationManager,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceDiagramDto {
    pub id: String,
    pub title: String,
    pub mermaid: String,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceTranscriptItemDto {
    pub id: u64,
    pub role: String,
    pub content: String,
    pub interrupted: bool,
    pub tools_used: Vec<String>,
    pub timestamp_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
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
fn build_ui_state(app: &EngineContext) -> Result<VoiceUiState, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    let tts = app
        .try_state::<Arc<TtsManager>>()
        .ok_or_else(|| "TTS manager unavailable".to_string())?;

    let status = convo.status();
    let tts_status = tts.status();
    let input_status = app
        .state::<Arc<crate::voice::VoiceSessionManager>>()
        .status();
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

pub fn voice_get_state(app: EngineContext) -> Result<VoiceUiState, String> {
    build_ui_state(&app)
}

pub async fn voice_check_hermes_status(
    app: EngineContext,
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

pub async fn voice_send_plan_to_t3(
    app: EngineContext,
    thread_id: Option<String>,
) -> Result<String, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    convo.send_plan_to_t3(thread_id).await
}

pub async fn voice_list_session_records(
    app: EngineContext,
    limit: Option<usize>,
) -> Result<Vec<VoiceSessionRecordSummary>, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or("Voice conversation manager unavailable")?;
    let convo = Arc::clone(convo);
    tokio::task::spawn_blocking(move || {
        convo.list_session_records(limit.unwrap_or(5).clamp(1, 100))
    })
    .await
    .map_err(|err| err.to_string())?
}

pub async fn voice_approve_hermes_task(
    app: EngineContext,
    task_id: String,
    decision: String,
    approval_id: String,
) -> Result<(), String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    convo
        .approve_hermes_task(&task_id, &decision, &approval_id)
        .await
}
