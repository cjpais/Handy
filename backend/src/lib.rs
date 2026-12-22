mod actions;
mod app_context;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod apple_intelligence;
mod audio_feedback;
pub mod audio_toolkit;
mod autostart;
mod catalog;
mod chinese_script;
pub mod cli;
mod clipboard;
mod commands;
mod control_api;
mod dictation_history;
mod dictation_perf;
pub mod editor;
pub use handy_engine_supervisor as engine_supervisor;

pub fn control_api_diarize_worker() -> i32 {
    control_api::run_diarize_worker()
}
pub(crate) mod events;
mod helpers;
mod history_learning;
mod input;
mod language_detection;
mod llm_client;
mod macos_ax;
mod managers;
mod notices;
mod overlay;
mod paste_tx;
pub mod portable;
pub use handy_secrets as secrets;
mod secure_input;
mod settings;
mod shortcut;
mod signal_handle;
mod stt_http;
mod system_languages;
mod transcription_coordinator;
mod transcription_hook;
mod tray;
mod utils;
pub mod voice;
mod voice_commands;
use crate::settings::get_settings;
pub use cli::CliArgs;
use env_filter::Builder as EnvFilterBuilder;
use managers::audio::AudioRecordingManager;
use managers::history::HistoryManager;
use managers::model::ModelManager;
use managers::transcription::TranscriptionManager;
use managers::transcription_jobs::TranscriptionJobManager;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
pub use transcription_coordinator::TranscriptionCoordinator;
pub static FILE_LOG_LEVEL: AtomicU8 = AtomicU8::new(log::LevelFilter::Debug as u8);
fn level_filter_from_u8(value: u8) -> log::LevelFilter {
    match value {
        0 => log::LevelFilter::Off,
        1 => log::LevelFilter::Error,
        2 => log::LevelFilter::Warn,
        3 => log::LevelFilter::Info,
        4 => log::LevelFilter::Debug,
        5 => log::LevelFilter::Trace,
        _ => log::LevelFilter::Trace,
    }
}

fn build_console_filter() -> env_filter::Filter {
    let mut builder = EnvFilterBuilder::new();

    match std::env::var("RUST_LOG") {
        Ok(spec) if !spec.trim().is_empty() => {
            if let Err(err) = builder.try_parse(&spec) {
                log::warn!(
                    "Ignoring invalid RUST_LOG value '{}': {}. Falling back to info-level console logging",
                    spec,
                    err
                );
                builder.filter_level(log::LevelFilter::Info);
            }
        }
        _ => {
            builder.filter_level(log::LevelFilter::Info);
        }
    }

    builder.build()
}

mod instance;
mod runtime;
use runtime::Backend;

struct Logger {
    file: std::sync::Mutex<std::fs::File>,
    console: env_filter::Filter,
}
impl log::Log for Logger {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        self.console.enabled(meta)
            || meta.level() <= level_filter_from_u8(FILE_LOG_LEVEL.load(Ordering::Relaxed))
    }
    fn log(&self, record: &log::Record) {
        use std::io::Write;
        if self.console.matches(record) {
            eprintln!("{} {}: {}", record.level(), record.target(), record.args());
        }
        if record.level() <= level_filter_from_u8(FILE_LOG_LEVEL.load(Ordering::Relaxed)) {
            if let Ok(mut file) = self.file.lock() {
                let _ = writeln!(
                    file,
                    "{} {} {}: {}",
                    chrono::Local::now(),
                    record.level(),
                    record.target(),
                    record.args()
                );
            }
        }
    }
    fn flush(&self) {
        use std::io::Write;
        if let Ok(mut file) = self.file.lock() {
            let _ = file.flush();
        }
    }
}
fn init_log(app: &Backend) -> anyhow::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = app.path().app_log_dir()?;
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("Handy.log");
    if path.metadata().is_ok_and(|m| m.len() > 5 * 1024 * 1024) {
        std::fs::rename(&path, dir.join("Handy.old.log"))?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    static LOGGER: std::sync::OnceLock<Logger> = std::sync::OnceLock::new();
    log::set_logger(LOGGER.get_or_init(|| Logger {
        file: std::sync::Mutex::new(file),
        console: build_console_filter(),
    }))
    .map_err(|e| anyhow::anyhow!("{e}"))?;
    log::set_max_level(log::LevelFilter::Trace);
    Ok(())
}
pub(crate) fn request_desktop_window(app: &Backend, target: &str) {
    events::request_open_window(app, target);
}
#[cfg(target_os = "macos")]
fn accessibility_trusted() -> bool {
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }
    unsafe { AXIsProcessTrusted() }
}
fn maybe_initialize_input_from_rust(app: &Backend) {
    let settings = settings::get_settings(app);
    if !settings.onboarding_completed {
        return;
    }

    #[cfg(target_os = "macos")]
    if !accessibility_trusted() {
        log::debug!("Skipping Rust-side input init: accessibility permission is not granted");
        return;
    }

    if let Err(e) = commands::initialize_enigo(app.clone()) {
        log::warn!("Rust-side Enigo initialization failed: {e}");
    }
    if let Err(e) = commands::initialize_shortcuts(app.clone()) {
        log::warn!("Rust-side shortcut initialization failed: {e}");
    }
}
fn initialize_core_logic(app_handle: &Backend) {
    // Initialize the managers. The audio recorder receives the streaming router
    // explicitly, so always-on microphone startup can wire live-preview frames
    // even before engine state is populated.
    let model_manager =
        Arc::new(ModelManager::new(app_handle).expect("Failed to initialize model manager"));
    let transcription_manager = Arc::new(
        TranscriptionManager::new(app_handle, model_manager.clone())
            .expect("Failed to initialize transcription manager"),
    );
    let recording_manager = Arc::new(
        AudioRecordingManager::new(app_handle, transcription_manager.stream_router())
            .expect("Failed to initialize recording manager"),
    );
    let history_manager =
        Arc::new(HistoryManager::new(app_handle).expect("Failed to initialize history manager"));

    app_handle.manage(recording_manager.clone());
    app_handle.manage(model_manager.clone());
    app_handle.manage(transcription_manager.clone());
    app_handle.manage(history_manager.clone());
    app_handle.manage(dictation_history::Writer::new().expect("Failed to start history writer"));
    runtime::spawn_blocking(move || {
        if let Err(e) = recording_manager.preload_vad() {
            log::debug!("VAD pre-load failed: {e}");
        }
    });
    app_handle.manage(tray::TrayState::new());
    app_handle.manage(TranscriptionJobManager::new(app_handle));
    let tts_manager = Arc::new(voice::TtsManager::new(app_handle.clone()));
    let voice_session = Arc::new(voice::VoiceSessionManager::new(
        app_handle.clone(),
        tts_manager.clone(),
    ));
    let voice_convo = Arc::new(voice::VoiceConversationManager::new(
        app_handle.clone(),
        voice_session.clone(),
        tts_manager.clone(),
    ));
    app_handle.manage(tts_manager);
    app_handle.manage(voice_session);
    app_handle.manage(voice_convo);
    signal_handle::setup_signal_handler(app_handle.clone());
}
fn run_headless_guarded<F>(operation: F) -> i32
where
    F: FnOnce() -> i32,
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(operation)) {
        Ok(code) => code,
        Err(payload) => {
            let message = if let Some(message) = payload.downcast_ref::<&str>() {
                (*message).to_string()
            } else if let Some(message) = payload.downcast_ref::<String>() {
                message.clone()
            } else {
                "unknown panic".to_string()
            };
            eprintln!("error: headless transcription panicked: {message}");
            1
        }
    }
}

#[cfg(test)]
mod headless_guard_tests {
    use super::run_headless_guarded;

    #[test]
    fn preserves_normal_exit_codes() {
        assert_eq!(run_headless_guarded(|| 2), 2);
    }

    #[test]
    fn converts_worker_panics_to_runtime_failures() {
        assert_eq!(run_headless_guarded(|| panic!("simulated failure")), 1);
    }
}
/// Headless one-shot transcription for the `--transcribe-file` / `--list-devices`
/// path. Drives the same `TranscriptionManager::transcribe` the app uses; no
/// mic, no VAD, no download. Returns a process exit code (0 ok, 1 runtime
/// failure, 2 bad input/usage).
fn run_headless_transcription(app: &Backend, args: &CliArgs) -> i32 {
    use std::time::Instant;

    // --list-devices: print registered compute devices (with indices) and exit.
    // Useful on multi-GPU machines to discover the index for --device-index.
    if args.list_devices {
        let tm = app.state::<Arc<TranscriptionManager>>();
        let devices = match crate::managers::transcription::describe_compute_devices(&tm) {
            Ok(devices) => devices,
            Err(e) => {
                eprintln!("error: {}", e);
                return 1;
            }
        };
        if devices.is_empty() {
            println!("No transcribe-cpp compute devices registered.");
        } else {
            println!("transcribe-cpp compute devices:");
            for d in &devices {
                println!("  {}", d);
            }
        }
        if args.transcribe_file.is_none() {
            return 0;
        }
    }

    // --list-models: print the model registry (catalog + on-disk + custom) with
    // their ids — the same ids `--model` accepts — then exit. `--json` emits the
    // full ModelInfo array for scripting.
    if args.list_models {
        let model_manager = app.state::<Arc<ModelManager>>();
        let models = model_manager.get_available_models();
        if args.json {
            match serde_json::to_string_pretty(&models) {
                Ok(s) => println!("{}", s),
                Err(e) => {
                    eprintln!("error: failed to serialize models: {}", e);
                    return 1;
                }
            }
        } else if models.is_empty() {
            println!("No models available.");
        } else {
            println!("Available models (✓ = installed):");
            let width = models.iter().map(|m| m.id.len()).max().unwrap_or(0);
            for m in &models {
                let mark = if m.is_downloaded { "✓" } else { " " };
                let rec = if m.is_recommended {
                    "  [recommended]"
                } else {
                    ""
                };
                println!(
                    "  {}  {:<width$}  {}{}",
                    mark,
                    m.id,
                    m.name,
                    rec,
                    width = width
                );
            }
        }
        if args.transcribe_file.is_none() {
            return 0;
        }
    }

    let Some(wav) = args.transcribe_file.clone() else {
        return 0;
    };

    // read_wav_samples reads 16-bit int samples and does no validation; the app
    // only ever saves 16 kHz mono 16-bit PCM, so reject anything else rather than
    // transcribe garbage / mis-time / mis-decode.
    match hound::WavReader::open(&wav) {
        Ok(reader) => {
            let spec = reader.spec();
            if spec.sample_rate != 16_000
                || spec.channels != 1
                || spec.bits_per_sample != 16
                || spec.sample_format != hound::SampleFormat::Int
            {
                eprintln!(
                    "error: expected 16 kHz mono 16-bit PCM WAV, got {} Hz / {} ch / {}-bit {:?}",
                    spec.sample_rate, spec.channels, spec.bits_per_sample, spec.sample_format
                );
                return 2;
            }
        }
        Err(e) => {
            eprintln!("error: cannot open {}: {}", wav.display(), e);
            return 2;
        }
    }

    let mut samples = match crate::audio_toolkit::read_wav_samples(&wav) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: failed to read {}: {}", wav.display(), e);
            return 2;
        }
    };
    if args.local_only && samples.is_empty() {
        eprintln!("error: the recording contains no audio");
        return 2;
    }
    let audio_secs = samples.len() as f64 / 16_000.0;

    let tm = app.state::<Arc<TranscriptionManager>>();

    let settings = get_settings(app);
    let http = settings.uses_http_stt();
    let model_id = if http {
        settings.stt_http_model
    } else {
        args.model.clone().unwrap_or(settings.selected_model)
    };
    if !http && model_id.is_empty() {
        eprintln!("error: no model selected (pass --model or pick one in the app)");
        return 2;
    }

    // --device-index hard-selects a compute device by its --list-devices registry
    // index (transcribe-cpp / whisper-family models only; not persisted). Omit it
    // to use the persisted accelerator setting.
    let device_index = args.device_index;
    let requested_device = match device_index {
        Some(idx) => format!("index {}", idx),
        None => "settings".to_string(),
    };

    // Cold load (timed).
    let load_start = Instant::now();
    let bound_backend = if http {
        Some("http".to_string())
    } else {
        if let Err(e) = tm.load_model_with_device(&model_id, device_index) {
            eprintln!("error: load_model('{}') failed: {}", model_id, e);
            return 1;
        }
        tm.current_backend()
    };
    let load_ms = load_start.elapsed().as_millis() as u64;

    let runs = args.repeat.unwrap_or(1).max(1);
    let mut times_ms: Vec<u64> = Vec::new();
    let mut text = String::new();
    for i in 0..runs {
        // If the model's unload-timeout is "Immediately", transcribe() unloads
        // the engine after each run; reload (untimed) so repeats keep working
        // and the inference timing below stays clean.
        if !http && !tm.is_model_loaded() {
            if let Err(e) = tm.load_model_with_device(&model_id, device_index) {
                eprintln!("error: reload before run {} failed: {}", i + 1, e);
                return 1;
            }
        }
        let t = Instant::now();
        let audio = if i + 1 == runs {
            std::mem::take(&mut samples)
        } else {
            samples.clone()
        };
        match tm.transcribe(audio) {
            Ok(out) => text = out,
            Err(e) => {
                eprintln!("error: transcribe failed: {}", e);
                return 1;
            }
        }
        times_ms.push(t.elapsed().as_millis() as u64);
    }
    let best_ms = times_ms.iter().copied().min().unwrap_or(0);
    let rtf = if best_ms > 0 {
        audio_secs / (best_ms as f64 / 1000.0)
    } else {
        0.0
    };

    if args.json {
        println!(
            "{}",
            serde_json::json!({
                "model": model_id,
                "requested_device": requested_device,
                "bound_backend": bound_backend,
                "audio_secs": audio_secs,
                "load_ms": load_ms,
                "transcribe_ms": times_ms,
                "best_ms": best_ms,
                "rtf": rtf,
                "text": text,
            })
        );
    } else {
        println!(
            "model={} device={} backend={} audio={:.2}s load={}ms best={}ms rtf={:.2}x",
            model_id,
            requested_device,
            bound_backend.as_deref().unwrap_or("?"),
            audio_secs,
            load_ms,
            best_ms,
            rtf,
        );
        println!("text: {}", text);
    }
    0
}

pub fn run(cli_args: CliArgs) -> anyhow::Result<i32> {
    #[cfg(target_os = "macos")]
    if std::env::var("HANDY_METAL_RESIDENCY").as_deref() == Ok("1") {
        // ggml treats GGML_METAL_NO_RESIDENCY as presence-based, so remove an
        // inherited value as well when explicitly opting back in.
        std::env::remove_var("GGML_METAL_NO_RESIDENCY");
    } else {
        std::env::set_var("GGML_METAL_NO_RESIDENCY", "1");
    }

    if cli_args.local_only {
        portable::initialize(false);
    } else {
        portable::init();
    }
    let app = Backend::new();
    let headless =
        cli_args.transcribe_file.is_some() || cli_args.list_devices || cli_args.list_models;
    let request = instance::Request::from_args(&cli_args);
    let instance = if headless {
        None
    } else {
        match instance::Instance::acquire(&app, request)? {
            Some(instance) => Some(instance),
            None => return Ok(0),
        }
    };
    if cli_args.local_only {
        settings::initialize_local_transcription_settings(&app, cli_args.language.as_deref())?;
    } else {
        init_log(&app)?;
    }
    app.manage(cli_args.clone());
    app.manage(notices::NoticeStore::default());
    app.manage(Arc::new(events::UiEventBus::new()));
    let settings = get_settings(&app);
    let level: log::LevelFilter = if cli_args.debug {
        log::LevelFilter::Trace
    } else {
        settings.log_level.into()
    };
    FILE_LOG_LEVEL.store(level as u8, Ordering::Relaxed);
    system_languages::log_system_languages();
    let Some(instance) = instance else {
        let models = Arc::new(ModelManager::discover(&app, !cli_args.local_only)?);
        let tm = Arc::new(TranscriptionManager::new(&app, models.clone())?);
        app.manage(models);
        app.manage(tm.clone());
        let code = run_headless_guarded(|| run_headless_transcription(&app, &cli_args));
        let _ = tm.unload_model();
        return Ok(code);
    };
    let mtm = objc2::MainThreadMarker::new().expect("main thread");
    let application = objc2_app_kit::NSApplication::sharedApplication(mtm);
    application.setActivationPolicy(objc2_app_kit::NSApplicationActivationPolicy::Prohibited);
    application.finishLaunching();
    app.manage(Arc::new(editor::EditorRuntime::new()));
    app.manage(TranscriptionCoordinator::new(app.clone()));
    initialize_core_logic(&app);
    editor::runtime::spawn_reconcile(app.clone());
    secure_input::init(&app);
    maybe_initialize_input_from_rust(&app);
    overlay::update_overlay_enabled_cache(settings.overlay_style != settings::OverlayStyle::None);
    if settings.control_api_enabled {
        control_api::start(app.clone(), settings.control_api_port);
    }
    control_api::start_ui_ipc(app.clone());
    instance.listen(app.clone())?;
    if !matches!(request, instance::Request::Open) {
        request.dispatch(&app);
    }
    let tm = app.state::<Arc<TranscriptionManager>>().clone();
    std::thread::spawn(move || managers::transcription::report_compute_devices(&tm));
    let code = app.run_until_exit();
    control_api::stop();
    control_api::stop_ui_ipc();
    if let Some(runtime) = app.try_state::<Arc<editor::EditorRuntime>>() {
        runtime::block_on(runtime.shutdown());
    }
    if let Some(convo) = app.try_state::<Arc<voice::VoiceConversationManager>>() {
        let _ = convo.stop();
    }
    if let Some(session) = app.try_state::<Arc<voice::VoiceSessionManager>>() {
        let _ = session.stop();
    }
    if let Some(tts) = app.try_state::<Arc<voice::TtsManager>>() {
        tts.shutdown();
    }
    if let Some(audio) = app.try_state::<Arc<AudioRecordingManager>>() {
        audio.finish_recording_output_on_exit();
    }

    app.state::<dictation_history::Writer>().flush();
    let _ = app.state::<Arc<TranscriptionManager>>().unload_model();
    code
}
