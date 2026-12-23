use crate::managers::performance::{ModelPerf, PerformanceManager};
use crate::managers::transcription::{BenchmarkResult, TranscriptionManager};
use std::sync::Arc;
use tauri::{AppHandle, Manager};

/// Per-model speed totals and latest benchmarks on this machine.
#[tauri::command]
#[specta::specta]
pub fn get_model_performance(app: AppHandle) -> Result<Vec<ModelPerf>, String> {
    let performance = app.state::<Arc<PerformanceManager>>();
    performance.list().map_err(|e| e.to_string())
}

/// Benchmark a model on this machine: load it (timing a cold load) and
/// transcribe the fixed built-in speech clip `runs` times (plus one uncounted
/// warm-up pass), then restore whatever model was loaded before. The result is
/// saved as the model's latest benchmark.
#[tauri::command]
#[specta::specta]
pub async fn benchmark_model(
    app: AppHandle,
    model_id: String,
    runs: Option<u32>,
) -> Result<BenchmarkResult, String> {
    let transcription = app.state::<Arc<TranscriptionManager>>().inner().clone();
    let runs = runs.unwrap_or(3).clamp(1, 10);
    let target = model_id.clone();

    let result =
        tauri::async_runtime::spawn_blocking(move || transcription.benchmark_model(&target, runs))
            .await
            .map_err(|e| format!("Benchmark task failed: {e}"))?
            .map_err(|e| e.to_string())?;

    Ok(result)
}

/// Forget every recorded speed total and benchmark.
#[tauri::command]
#[specta::specta]
pub fn clear_model_performance(app: AppHandle) -> Result<(), String> {
    let performance = app.state::<Arc<PerformanceManager>>();
    performance.clear().map_err(|e| e.to_string())
}
