use crate::managers::transcription::TranscriptionManager;
use serde::Serialize;
use std::sync::Arc;
#[derive(Serialize)]
pub struct ModelLoadStatus {
    is_loaded: bool,
    current_model: Option<String>,
}
pub fn get_model_load_status(
    transcription_manager: &Arc<TranscriptionManager>,
) -> Result<ModelLoadStatus, String> {
    Ok(ModelLoadStatus {
        is_loaded: transcription_manager.is_model_loaded(),
        current_model: transcription_manager.get_current_model(),
    })
}
