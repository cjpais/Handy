use crate::{
    control_api::operations::{update_desktop, Operation},
    settings::{AppProfile, ReplacementRule, VoiceSnippet},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use specta::Type;
use tauri::AppHandle;

#[derive(Deserialize, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AutomationSetting {
    AudioDuckingEnabled(bool),
    AudioDuckingLevel(f32),
    PauseMediaWhileRecording(bool),
    SilenceGateEnabled(bool),
    ContextAwarePostProcessing(bool),
    IncludeRecentHistoryContext(bool),
    RedactSecretsBeforeLlm(bool),
    MidRecordingPartialSend(bool),
    PartialSendPauseMs(u32),
    PrivacyModeRamOnly(bool),
    AppProfilesEnabled(bool),
    ControlApiEnabled(bool),
    EditModePrompt(String),
}

#[tauri::command]
#[specta::specta]
pub async fn update_automation_setting(
    app: AppHandle,
    setting: AutomationSetting,
) -> Result<(), String> {
    update_desktop(app, Operation::PatchSettings, json!({"patch": setting})).await
}

#[derive(Deserialize, Serialize, Type)]
pub struct AutomationItemEnabled {
    id: String,
    enabled: bool,
}

#[derive(Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AutomationItemChange {
    UpsertProfile(AppProfile),
    DeleteProfile(String),
    SetProfileEnabled(AutomationItemEnabled),
    UpsertReplacement(ReplacementRule),
    DeleteReplacement(String),
    SetReplacementEnabled(AutomationItemEnabled),
    UpsertSnippet(VoiceSnippet),
    DeleteSnippet(String),
    SetSnippetEnabled(AutomationItemEnabled),
}

#[tauri::command]
#[specta::specta]
pub async fn update_automation_item(
    app: AppHandle,
    change: AutomationItemChange,
) -> Result<(), String> {
    use AutomationItemChange::*;
    let (operation, arguments) = match change {
        UpsertProfile(profile) => (Operation::UpsertProfile, json!(profile)),
        DeleteProfile(id) => (Operation::DeleteProfile, json!({ "id": id })),
        SetProfileEnabled(item) => (Operation::SetProfileEnabled, json!(item)),
        UpsertReplacement(rule) => (Operation::UpsertReplacement, json!(rule)),
        DeleteReplacement(id) => (Operation::DeleteReplacement, json!({ "id": id })),
        SetReplacementEnabled(item) => (Operation::SetReplacementEnabled, json!(item)),
        UpsertSnippet(snippet) => (Operation::UpsertSnippet, json!(snippet)),
        DeleteSnippet(id) => (Operation::DeleteSnippet, json!({ "id": id })),
        SetSnippetEnabled(item) => (Operation::SetSnippetEnabled, json!(item)),
    };
    update_desktop(app, operation, arguments).await
}
