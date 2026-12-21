use std::sync::Arc;

use crate::runtime::Backend as EngineContext;
use serde::Serialize;

use crate::settings::get_settings;
use crate::voice::{
    archive::VoiceSessionRecordSummary,
    convo::VoiceUiContent,
    hermes_bridge::{HermesBridge, HermesHealthStatus, HermesMode},
    TtsManager, VoiceConversationManager,
};

#[derive(Serialize)]
pub(crate) struct VoiceUiState {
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
    pub plan_path: Option<String>,
    #[serde(flatten)]
    content: VoiceUiContent,
    pub last_error: Option<String>,
}
pub(crate) fn voice_get_state(
    app: &EngineContext,
    cursor: Option<&str>,
) -> Result<VoiceUiState, String> {
    let convo = app
        .try_state::<Arc<VoiceConversationManager>>()
        .ok_or_else(|| "Voice conversation manager unavailable".to_string())?;
    let tts = app
        .try_state::<Arc<TtsManager>>()
        .ok_or_else(|| "TTS manager unavailable".to_string())?;

    let (status, content) = convo.ui_snapshot(cursor);
    let tts_status = tts.status();
    let input_status = app
        .state::<Arc<crate::voice::VoiceSessionManager>>()
        .status();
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
        plan_path: status.plan_path,
        content,
        last_error: status.last_error.or(tts_status.last_error),
    })
}

pub async fn voice_check_hermes_status(
    app: EngineContext,
    hermes_url: Option<String>,
) -> HermesHealthStatus {
    let settings = get_settings(&app);
    let url = hermes_url
        .as_deref()
        .or(settings.voice_hermes_url.as_deref());
    match crate::voice::hermes_bridge::resolve_hermes_connection_for(
        url,
        None,
        settings.voice_hermes_url.as_deref(),
    )
    .and_then(HermesBridge::new)
    {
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
