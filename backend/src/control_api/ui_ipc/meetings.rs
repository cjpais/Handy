use super::{parse_body, ApiError, Backend, Request};
use crate::{
    audio_toolkit::read_wav_samples,
    managers::{
        history::HistoryManager, model::ModelManager, transcription_jobs::TranscriptionJobManager,
    },
    notices::{self, Notice, NoticeCode, NoticeSource},
    settings::{get_settings, with_disk_job_settings, AppSettings},
};
use anyhow::{ensure, Context, Result};
use hf_hub::api::tokio::CancellationToken;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::Semaphore;
use transcribe_cpp::{CancelToken, DiarizeOptions, Model, SpeakerSegment};

static IMPORT_SLOT: Semaphore = Semaphore::const_new(1);
static MODEL_DOWNLOAD: Mutex<Option<CancellationToken>> = Mutex::new(None);
static MODEL_DOWNLOAD_FAILED: AtomicBool = AtomicBool::new(false);
static SPEAKERS: Mutex<Option<Work>> = Mutex::new(None);
static NOTES: Mutex<Option<Work>> = Mutex::new(None);
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static DIARIZE_PID: Mutex<Option<u32>> = Mutex::new(None);

struct Work {
    id: i64,
    cancel: CancellationToken,
}

#[derive(Clone, Copy)]
enum Analysis {
    Speakers,
    Notes,
}

impl Analysis {
    fn slot(self) -> &'static Mutex<Option<Work>> {
        match self {
            Self::Speakers => &SPEAKERS,
            Self::Notes => &NOTES,
        }
    }

    fn statements(self) -> (&'static str, &'static str) {
        match self {
            Self::Speakers => (
                "UPDATE meetings SET speaker_turns = ?1, speaker_error = 0 WHERE history_id = ?2",
                "UPDATE meetings SET speaker_error = 1 WHERE history_id = ?1",
            ),
            Self::Notes => (
                "UPDATE meetings SET notes = ?1, notes_error = 0 WHERE history_id = ?2",
                "UPDATE meetings SET notes_error = 1 WHERE history_id = ?1",
            ),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MeetingSpeakerTurn {
    speaker_id: i32,
    start_ms: i64,
    end_ms: i64,
}

#[derive(Serialize, Deserialize)]
struct MeetingNotes {
    summary: String,
    decisions: Vec<String>,
    action_items: Vec<String>,
}

#[derive(Serialize)]
struct MeetingListItem {
    history_id: i64,
    title: String,
    timestamp: i64,
}

#[derive(Serialize)]
struct MeetingRecord {
    #[serde(flatten)]
    item: MeetingListItem,
    transcript: String,
    source_name: String,
    speaker_turns: Option<Vec<MeetingSpeakerTurn>>,
    speaker_names: BTreeMap<i32, String>,
    notes: Option<MeetingNotes>,
    speaker_error: bool,
    notes_error: bool,
    speaker_running: bool,
    notes_running: bool,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct NotesProvider {
    id: String,
    label: String,
    model: String,
    base_url: String,
}

fn notes_provider(settings: &AppSettings) -> Option<NotesProvider> {
    let provider = settings.active_post_process_provider()?;
    if provider.is_editor_target() {
        return None;
    }
    let model = settings.post_process_models.get(&provider.id)?;
    (!model.trim().is_empty()).then(|| NotesProvider {
        id: provider.id.clone(),
        label: provider.label.clone(),
        model: model.clone(),
        base_url: provider.base_url.clone(),
    })
}

fn connection(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meetings (
            history_id INTEGER PRIMARY KEY,
            title TEXT NOT NULL,
            capture_id TEXT NOT NULL UNIQUE,
            speaker_turns TEXT,
            speaker_names TEXT NOT NULL DEFAULT '{}',
            notes TEXT,
            speaker_error BOOLEAN NOT NULL DEFAULT 0,
            notes_error BOOLEAN NOT NULL DEFAULT 0
        );
        CREATE TRIGGER IF NOT EXISTS delete_meeting_after_history_delete
        AFTER DELETE ON transcription_history
        BEGIN
            DELETE FROM meetings WHERE history_id = OLD.id;
        END;",
    )?;
    Ok(conn)
}

fn meeting_list(conn: &Connection, query: &str) -> Result<Vec<MeetingListItem>> {
    let mut stmt = conn.prepare(
        "SELECT h.id, m.title, h.timestamp, h.transcription_text, m.speaker_names, m.notes
         FROM meetings m JOIN transcription_history h ON h.id = m.history_id
         ORDER BY h.timestamp DESC, h.id DESC",
    )?;
    let query = query.trim().to_lowercase();
    let mut rows = stmt.query([])?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        let title: String = row.get(1)?;
        if query.is_empty()
            || title.to_lowercase().contains(&query)
            || (3..=5).any(|index| {
                row.get_ref(index)
                    .ok()
                    .and_then(|value| value.as_str().ok())
                    .is_some_and(|value| value.to_lowercase().contains(&query))
            })
        {
            items.push(MeetingListItem {
                history_id: row.get(0)?,
                title,
                timestamp: row.get(2)?,
            });
        }
    }
    Ok(items)
}

fn record(conn: &Connection, id: i64) -> Result<Option<MeetingRecord>> {
    let row = conn
        .query_row(
            "SELECT m.title, h.timestamp, h.transcription_text, m.speaker_turns,
                m.speaker_names, m.notes, m.speaker_error, m.notes_error, h.source_name
         FROM meetings m JOIN transcription_history h ON h.id = m.history_id
         WHERE h.id = ?1",
            [id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            },
        )
        .optional()?;
    let Some((
        title,
        timestamp,
        transcript,
        turns,
        names,
        notes,
        speaker_error,
        notes_error,
        source_name,
    )) = row
    else {
        return Ok(None);
    };
    Ok(Some(MeetingRecord {
        item: MeetingListItem {
            history_id: id,
            title,
            timestamp,
        },
        transcript,
        source_name,
        speaker_turns: turns.as_deref().map(serde_json::from_str).transpose()?,
        speaker_names: serde_json::from_str(&names)?,
        notes: notes.as_deref().map(serde_json::from_str).transpose()?,
        speaker_error,
        notes_error,
        speaker_running: is_running(&SPEAKERS, id),
        notes_running: is_running(&NOTES, id),
    }))
}

fn db_path(app: &Backend) -> Result<PathBuf, ApiError> {
    Ok(crate::portable::app_data_dir(app)
        .map_err(ApiError::internal)?
        .join("history.db"))
}

fn history(app: &Backend) -> Arc<HistoryManager> {
    app.state::<Arc<HistoryManager>>().clone()
}

fn ensure_writable(app: &Backend) -> Result<(), ApiError> {
    history(app).ensure_disk_jobs_allowed().map_err(|_| {
        ApiError(
            409,
            "Meeting recording is unavailable in RAM-only mode.".into(),
        )
    })
}

fn not_found() -> ApiError {
    ApiError(404, "Meeting not found".into())
}

fn is_running(slot: &Mutex<Option<Work>>, id: i64) -> bool {
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .is_some_and(|work| work.id == id)
}

fn start(slot: &Mutex<Option<Work>>, id: i64) -> Result<CancellationToken, ApiError> {
    if SHUTTING_DOWN.load(Ordering::Acquire) {
        return Err(ApiError(503, "Meeting analysis is shutting down.".into()));
    }
    let mut work = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if SHUTTING_DOWN.load(Ordering::Acquire) {
        return Err(ApiError(503, "Meeting analysis is shutting down.".into()));
    }
    if work.is_some() {
        return Err(ApiError(409, "Another meeting analysis is running.".into()));
    }
    let cancel = CancellationToken::new();
    *work = Some(Work {
        id,
        cancel: cancel.clone(),
    });
    Ok(cancel)
}

pub(super) fn cancel_all() {
    SHUTTING_DOWN.store(true, Ordering::Release);
    for slot in [&SPEAKERS, &NOTES] {
        if let Some(work) = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            work.cancel.cancel();
        }
    }
    if let Some(download) = MODEL_DOWNLOAD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
    {
        download.cancel();
    }
    // The worker owns child kill/reap. Shutdown only waits for that slot to clear
    // so a reused PID cannot receive SIGTERM.
    for _ in 0..100 {
        let busy = SPEAKERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
            || NOTES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
            || MODEL_DOWNLOAD
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some()
            || DIARIZE_PID
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some();
        if !busy {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn cancel(slot: &Mutex<Option<Work>>, id: i64) {
    let work = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(work) = work.as_ref().filter(|work| work.id == id) {
        work.cancel.cancel();
    }
}

async fn db<T: Send + 'static>(
    path: PathBuf,
    operation: impl FnOnce(Connection) -> Result<T> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(move || operation(connection(&path)?))
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)
}

pub(super) async fn dispatch(
    app: &Backend,
    request: &Request,
    tail: &str,
    query: &str,
) -> Result<Value, ApiError> {
    let path = db_path(app)?;
    let ok = json!({"ok": true});
    match (request.method.as_str(), tail) {
        ("GET", "") => {
            let query = form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == "query")
                .map(|(_, query)| query.into_owned())
                .unwrap_or_default();
            return Ok(json!(
                db(path, move |conn| meeting_list(&conn, &query)).await?
            ));
        }
        ("GET", "/configuration") => {
            let settings = get_settings(app);
            let models = app.state::<Arc<ModelManager>>();
            let download = MODEL_DOWNLOAD
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            return Ok(json!({
                "ram_only": settings.privacy_mode_ram_only,
                "model_ready": models.meeting_diarizer_path().is_some(),
                "model_downloading": download.is_some(),
                "model_download_failed": MODEL_DOWNLOAD_FAILED.load(Ordering::Relaxed),
                "provider": notes_provider(&settings),
            }));
        }
        ("POST", "/model/download") => {
            if SHUTTING_DOWN.load(Ordering::Acquire) {
                return Err(ApiError(503, "Meeting analysis is shutting down.".into()));
            }
            let mut download = MODEL_DOWNLOAD
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if SHUTTING_DOWN.load(Ordering::Acquire) {
                return Err(ApiError(503, "Meeting analysis is shutting down.".into()));
            }
            if download.is_none() {
                let cancel = CancellationToken::new();
                MODEL_DOWNLOAD_FAILED.store(false, Ordering::Relaxed);
                *download = Some(cancel.clone());
                let models = app.state::<Arc<ModelManager>>().clone();
                crate::runtime::spawn(async move {
                    if let Err(error) = models.download_meeting_diarizer(&cancel).await {
                        MODEL_DOWNLOAD_FAILED.store(!cancel.is_cancelled(), Ordering::Relaxed);
                        log::warn!("Meeting speaker model download failed: {error}");
                    }
                    *MODEL_DOWNLOAD
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                });
            }
            return Ok(ok);
        }
        ("POST", "/model/cancel") => {
            let download = MODEL_DOWNLOAD
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(cancel) = download.as_ref() {
                cancel.cancel();
            }
            return Ok(ok);
        }
        ("POST", "/import") => return import(app, path, parse_body(&request.body)?).await,
        _ => {}
    }
    let (id, action) = tail
        .strip_prefix('/')
        .unwrap_or("")
        .split_once('/')
        .unwrap_or((tail.trim_start_matches('/'), ""));
    let id = id.parse::<i64>().map_err(|_| not_found())?;
    let record = db(path.clone(), move |conn| record(&conn, id))
        .await?
        .ok_or_else(not_found)?;
    match (request.method.as_str(), action) {
        ("GET", "") => Ok(json!(record)),
        ("DELETE", "") => {
            cancel(&SPEAKERS, id);
            cancel(&NOTES, id);
            app.state::<Arc<TranscriptionJobManager>>()
                .cancel(id)
                .map_err(ApiError::internal)?;
            history(app)
                .delete_entry(id)
                .await
                .map_err(ApiError::internal)?;
            crate::events::publish_history_deleted(app, vec![id]);
            Ok(ok)
        }
        ("POST", "speaker-name") => {
            ensure_writable(app)?;
            #[derive(Deserialize)]
            struct Name {
                speaker_id: i32,
                name: String,
            }
            let args: Name = parse_body(&request.body)?;
            let name = args.name.trim();
            if name.chars().count() > 120
                || !record.speaker_turns.as_ref().is_some_and(|turns| {
                    turns.iter().any(|turn| turn.speaker_id == args.speaker_id)
                })
            {
                return Err(ApiError::bad("Invalid speaker name."));
            }
            let name = name.to_owned();
            let history = history(app);
            db(path, move |mut conn| {
                with_disk_job_settings(|| {
                    history.ensure_disk_jobs_allowed()?;
                    let tx = conn.transaction()?;
                    let names: String = tx.query_row(
                        "SELECT speaker_names FROM meetings WHERE history_id = ?1",
                        [id],
                        |r| r.get(0),
                    )?;
                    let mut names: BTreeMap<i32, String> = serde_json::from_str(&names)?;
                    if name.is_empty() {
                        names.remove(&args.speaker_id);
                    } else {
                        names.insert(args.speaker_id, name);
                    }
                    tx.execute(
                        "UPDATE meetings SET speaker_names = ?1 WHERE history_id = ?2",
                        params![serde_json::to_string(&names)?, id],
                    )?;
                    tx.commit()?;
                    Ok(())
                })
            })
            .await?;
            Ok(ok)
        }
        ("POST", "speakers") => {
            ensure_writable(app)?;
            if record.speaker_turns.is_some() {
                return Ok(ok);
            }
            let model = app
                .state::<Arc<ModelManager>>()
                .meeting_diarizer_path()
                .ok_or_else(|| ApiError(409, "Download the speaker model first.".into()))?;
            let history = history(app);
            let entry = history
                .get_entry_by_id(id)
                .await
                .map_err(ApiError::internal)?
                .ok_or_else(not_found)?;
            let audio = history.get_audio_file_path(&entry.file_name);
            let cancel = start(&SPEAKERS, id)?;
            let app = app.clone();
            crate::runtime::spawn(async move {
                run_speakers(app, path, id, model, audio, cancel).await;
            });
            Ok(ok)
        }
        ("POST", "notes") => {
            ensure_writable(app)?;
            #[derive(Deserialize)]
            struct Consent {
                consent: bool,
                provider: NotesProvider,
            }
            let args: Consent = parse_body(&request.body)?;
            let settings = get_settings(app);
            if !args.consent || notes_provider(&settings).as_ref() != Some(&args.provider) {
                return Err(ApiError(
                    409,
                    "Confirm the current post-processing provider before generating notes.".into(),
                ));
            }
            if record.transcript.trim().is_empty() {
                return Err(ApiError(
                    409,
                    "Wait for the meeting transcript before generating notes.".into(),
                ));
            }
            let cancel = start(&NOTES, id)?;
            let app = app.clone();
            crate::runtime::spawn(async move {
                run_notes(app, path, id, settings, record.transcript, cancel).await;
            });
            Ok(ok)
        }
        ("POST", "cancel-speakers") => {
            cancel(&SPEAKERS, id);
            Ok(ok)
        }
        ("POST", "cancel-notes") => {
            cancel(&NOTES, id);
            Ok(ok)
        }
        _ => Err(not_found()),
    }
}

#[derive(Deserialize)]
struct Import {
    path: PathBuf,
    title: String,
    capture_id: String,
    #[serde(default)]
    allow_http_upload: bool,
}

struct SavedMeeting {
    id: i64,
    inserted: bool,
}

fn recording_file_name(capture_id: &str) -> String {
    use std::fmt::Write;

    // Keep SQLite's distinct capture IDs distinct on case-insensitive volumes.
    let mut name = String::from("handy-meeting-");
    for byte in capture_id.bytes() {
        let _ = write!(name, "{byte:02x}");
    }
    name.push_str(".wav");
    name
}

fn save_meeting(
    conn: &mut Connection,
    history: &HistoryManager,
    args: &Import,
    title: &str,
) -> Result<SavedMeeting> {
    if let Some(id) = conn
        .query_row(
            "SELECT history_id FROM meetings WHERE capture_id = ?1",
            [&args.capture_id],
            |row| row.get(0),
        )
        .optional()?
    {
        return Ok(SavedMeeting {
            id,
            inserted: false,
        });
    }

    let mut samples = crate::audio_toolkit::audio::Recording::open(&args.path)?;
    ensure!(samples.len() > 0, "Meeting recording has no audio");
    // A retry replaces any WAV or partial file left before this capture's commit.
    let entry = with_disk_job_settings(|| {
        history.ensure_disk_jobs_allowed()?;
        let staged = samples
            .stage(history.recordings_dir(), || true)?
            .context("Meeting import cancelled")?;
        history.save_file_entry_with(
            conn,
            recording_file_name(&args.capture_id),
            format!("Meeting-{}.wav", args.capture_id),
            staged,
            true,
            |tx, id| {
                tx.execute(
                    "INSERT INTO meetings (history_id, title, capture_id) VALUES (?1, ?2, ?3)",
                    params![id, title, args.capture_id],
                )?;
                Ok(())
            },
        )
    })?;
    Ok(SavedMeeting {
        id: entry.id,
        inserted: true,
    })
}

async fn import(app: &Backend, path: PathBuf, args: Import) -> Result<Value, ApiError> {
    if !args.allow_http_upload {
        return Err(ApiError(
            409,
            "Confirm possible HTTP audio upload before saving the meeting.".into(),
        ));
    }
    ensure_writable(app)?;
    let title = args.title.trim().to_owned();
    if !args.path.is_absolute()
        || title.is_empty()
        || title.chars().count() > 200
        || args.capture_id.len() != 36
        || !args
            .capture_id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        || args.path.file_name().and_then(|file| file.to_str())
            != Some(&format!("Meeting-{}.wav", args.capture_id))
    {
        return Err(ApiError::bad("Invalid meeting recording."));
    }
    let permit = IMPORT_SLOT
        .try_acquire()
        .map_err(|_| ApiError(503, "Another meeting import is running.".into()))?;
    let app = app.clone();
    let id = db(path, move |mut conn| {
        let _permit = permit;
        let entry = save_meeting(&mut conn, &history(&app), &args, &title)?;
        let jobs = app.state::<Arc<TranscriptionJobManager>>();
        if entry.inserted {
            jobs.queue_saved_file(entry.id);
            crate::events::publish_history_changed(&app, entry.id);
        } else if !jobs
            .active_jobs()
            .iter()
            .any(|job| job.entry_id == entry.id)
            && conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM transcription_history WHERE id = ?1
                    AND transcription_text = '' AND job_outcome IS NULL)",
                [entry.id],
                |row| row.get::<_, bool>(0),
            )?
        {
            // The engine can stop after committing the import but before transcription finishes.
            jobs.queue_saved_file(entry.id);
        }
        Ok(entry.id)
    })
    .await?;
    Ok(json!({"history_id": id}))
}

pub(super) fn run_diarize_worker() -> i32 {
    let mut args = std::env::args().skip(2);
    let (Some(model), Some(audio)) = (args.next(), args.next()) else {
        eprintln!("error: --diarize-worker requires model and audio paths");
        return 2;
    };
    match diarize_in_process(Path::new(&model), Path::new(&audio), &CancelToken::new()) {
        Ok(turns) => match serde_json::to_string(&turns) {
            Ok(json) => {
                println!("{json}");
                0
            }
            Err(error) => {
                eprintln!("error: {error}");
                1
            }
        },
        Err(error) => {
            eprintln!("error: {error:#}");
            1
        }
    }
}

fn diarize(model: &Path, audio: &Path, cancel: &CancelToken) -> Result<Vec<MeetingSpeakerTurn>> {
    if cfg!(test) {
        return diarize_in_process(model, audio, cancel);
    }
    let exe = std::env::current_exe().context("Could not locate handy-engine")?;
    let mut child = std::process::Command::new(exe)
        .arg("--diarize-worker")
        .arg(model)
        .arg(audio)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("Could not start diarization worker")?;
    let child_pid = child.id();
    *DIARIZE_PID
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(child_pid);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut pipe) = stdout {
            use std::io::Read;
            let _ = pipe.read_to_string(&mut buf);
        }
        buf
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = String::new();
        if let Some(mut pipe) = stderr {
            use std::io::Read;
            let _ = pipe.read_to_string(&mut buf);
        }
        buf
    });
    let result = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            match child.wait() {
                Ok(_) => clear_diarize_pid(child_pid),
                Err(error) => {
                    break Err(anyhow::anyhow!(
                        "Diarization cancelled but worker was not reaped: {error}"
                    ));
                }
            }
            let _ = stdout_reader.join();
            let _ = stderr_reader.join();
            break Err(anyhow::anyhow!("Diarization cancelled"));
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                clear_diarize_pid(child_pid);
                let stdout = stdout_reader.join().unwrap_or_default();
                let stderr = stderr_reader.join().unwrap_or_default();
                break if status.success() {
                    serde_json::from_str(stdout.trim()).context("Invalid diarization worker output")
                } else {
                    Err(anyhow::anyhow!(
                        "Diarization worker failed: {}",
                        stderr.trim()
                    ))
                };
            }
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                if child.wait().is_ok() {
                    clear_diarize_pid(child_pid);
                }
                break Err(error.into());
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    result
}

fn clear_diarize_pid(pid: u32) {
    let mut slot = DIARIZE_PID
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *slot == Some(pid) {
        *slot = None;
    }
}

fn diarize_in_process(
    model: &Path,
    audio: &Path,
    cancel: &CancelToken,
) -> Result<Vec<MeetingSpeakerTurn>> {
    let samples = read_wav_samples(audio)?;
    ensure!(
        !samples.is_empty() && !cancel.is_cancelled(),
        "No audio or cancelled"
    );
    let model = Model::load(model)?;
    let mut session = model.diarize_session()?;
    session.set_cancel_token(cancel);
    let segments = session.run(&samples, &DiarizeOptions::default())?;
    Ok(speaker_turns(segments, samples.len() as i64 / 16))
}

fn speaker_turns(segments: Vec<SpeakerSegment>, duration_ms: i64) -> Vec<MeetingSpeakerTurn> {
    let mut turns = Vec::new();
    for segment in segments {
        let start_ms = segment.t0_ms.clamp(0, duration_ms);
        let end_ms = segment.t1_ms.clamp(0, duration_ms);
        if segment.speaker_id >= 0 && end_ms > start_ms {
            turns.push(MeetingSpeakerTurn {
                speaker_id: segment.speaker_id,
                start_ms,
                end_ms,
            });
        }
    }
    turns.sort_by_key(|turn| (turn.start_ms, turn.end_ms, turn.speaker_id));
    turns
}

async fn run_speakers(
    app: Backend,
    path: PathBuf,
    id: i64,
    model: PathBuf,
    audio: PathBuf,
    cancel: CancellationToken,
) {
    let token = CancelToken::new();
    let mut inference = tokio::task::spawn_blocking({
        let token = token.clone();
        move || diarize(&model, &audio, &token)
    });
    let result = tokio::select! {
        result = &mut inference => result,
        _ = cancel.cancelled() => { token.cancel(); inference.await }
    };
    save_result(
        Analysis::Speakers,
        &app,
        path,
        id,
        cancel,
        result
            .map_err(anyhow::Error::from)
            .and_then(|turns| turns)
            .and_then(|turns| serde_json::to_string(&turns).map_err(Into::into)),
    )
    .await;
}

fn parse_notes(content: &str) -> Result<String> {
    let content = content.trim();
    let content = content
        .strip_prefix("```json")
        .or_else(|| content.strip_prefix("```"))
        .and_then(|text| text.strip_suffix("```"))
        .unwrap_or(content);
    let notes: MeetingNotes =
        serde_json::from_str(content).context("Meeting notes response is not valid JSON")?;
    ensure!(!notes.summary.trim().is_empty(), "Meeting summary is empty");
    Ok(serde_json::to_string(&notes)?)
}

async fn run_notes(
    app: Backend,
    path: PathBuf,
    id: i64,
    settings: AppSettings,
    transcript: String,
    cancel: CancellationToken,
) {
    let result = tokio::select! {
        result = tokio::time::timeout(std::time::Duration::from_secs(180), crate::actions::request_meeting_notes(&settings, &transcript)) => {
            result.map_err(anyhow::Error::from).and_then(|content| content.context("The post-processing provider returned no notes"))
                .and_then(|content| parse_notes(&content))
        }
        _ = cancel.cancelled() => Err(anyhow::anyhow!("Meeting notes cancelled")),
    };
    save_result(Analysis::Notes, &app, path, id, cancel, result).await;
}

async fn save_result(
    analysis: Analysis,
    app: &Backend,
    path: PathBuf,
    id: i64,
    cancel: CancellationToken,
    result: Result<String>,
) {
    let history = history(app);
    let succeeded = result.is_ok();
    let update = db(path, move |conn| {
        with_disk_job_settings(|| {
            if cancel.is_cancelled() || history.ensure_disk_jobs_allowed().is_err() {
                return Ok(0);
            }
            let (success, failure) = analysis.statements();
            let rows = match result {
                Ok(value) => conn.execute(success, params![value, id])?,
                Err(error) => {
                    log::warn!("Analysis failed for meeting {id}: {error}");
                    conn.execute(failure, [id])?
                }
            };
            Ok(rows)
        })
    })
    .await;
    let (source, code) = match analysis {
        Analysis::Speakers => (
            NoticeSource::MeetingSpeakers,
            NoticeCode::MeetingSpeakersFailed,
        ),
        Analysis::Notes => (NoticeSource::MeetingNotes, NoticeCode::MeetingNotesFailed),
    };
    match update {
        Ok(0) => {}
        Ok(_) if succeeded => notices::clear(app, source),
        outcome => {
            if let Err(error) = outcome {
                log::warn!("Meeting analysis could not be saved: {}", error.1);
            }
            notices::raise(app, Notice::new(code, source));
        }
    }
    *analysis
        .slot()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn import_requires_explicit_upload_consent_before_accessing_recording() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let app = Backend::new();
        let capture_id = "00000000-0000-0000-0000-000000000000";
        let mut body = json!({
            "path": dir.path().join(format!("Meeting-{capture_id}.wav")),
            "title": "Private meeting",
            "capture_id": capture_id,
        });
        for consent in [None, Some(false)] {
            if let Some(consent) = consent {
                body["allow_http_upload"] = json!(consent);
            }
            let error = import(
                &app,
                path.clone(),
                serde_json::from_value(body.clone()).unwrap(),
            )
            .await
            .unwrap_err();
            assert_eq!(error.0, 409);
            assert!(!path.exists());
        }
    }

    #[test]
    fn speaker_offsets_are_sorted_clamped_and_support_overlap() {
        let segment = |speaker_id, t0_ms, t1_ms| SpeakerSegment {
            speaker_id,
            t0_ms,
            t1_ms,
            p: 0.8,
        };
        let turns = speaker_turns(
            vec![
                segment(1, 400, 1200),
                segment(0, -20, 700),
                segment(3, 1200, 1300),
                segment(-1, 5, 50),
            ],
            1000,
        );
        assert_eq!(
            turns,
            vec![
                MeetingSpeakerTurn {
                    speaker_id: 0,
                    start_ms: 0,
                    end_ms: 700
                },
                MeetingSpeakerTurn {
                    speaker_id: 1,
                    start_ms: 400,
                    end_ms: 1000
                },
            ]
        );
    }

    fn import_fixture() -> (tempfile::TempDir, HistoryManager, Import) {
        let dir = tempfile::tempdir().unwrap();
        let history = HistoryManager::new_for_file_save_test(dir.path());
        let capture_id = "00000000-0000-0000-0000-000000000001".to_owned();
        let path = dir.path().join(format!("Meeting-{capture_id}.wav"));
        crate::audio_toolkit::save_wav_file(&path, &[0.25; 16]).unwrap();
        let args = Import {
            path,
            title: "Planning".to_owned(),
            capture_id,
            allow_http_upload: true,
        };
        (dir, history, args)
    }

    #[tokio::test]
    async fn analysis_success_clears_only_its_own_failure_notice() {
        let (dir, history, args) = import_fixture();
        let path = dir.path().join("history.db");
        let mut conn = connection(&path).unwrap();
        let id = save_meeting(&mut conn, &history, &args, &args.title)
            .unwrap()
            .id;
        let app = Backend::new();
        app.manage(Arc::new(history));
        app.manage(notices::NoticeStore::default());
        let active = || notices::get_active_notices(app.state());
        for analysis in [Analysis::Speakers, Analysis::Notes] {
            save_result(
                analysis,
                &app,
                path.clone(),
                id,
                CancellationToken::new(),
                Err(anyhow::anyhow!("private provider error")),
            )
            .await;
        }
        assert_eq!(
            active()[0],
            Notice::new(NoticeCode::MeetingNotesFailed, NoticeSource::MeetingNotes)
        );
        save_result(
            Analysis::Notes,
            &app,
            path,
            id,
            CancellationToken::new(),
            parse_notes(r#"{"summary":"Plan","action_items":[],"decisions":[]}"#),
        )
        .await;
        assert_eq!(
            active(),
            vec![Notice::new(
                NoticeCode::MeetingSpeakersFailed,
                NoticeSource::MeetingSpeakers
            )]
        );
    }

    #[test]
    fn meeting_import_rolls_back_both_rows_and_audio_when_commit_fails() {
        let (dir, history, args) = import_fixture();
        let mut conn = connection(&dir.path().join("history.db")).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
            CREATE TABLE commit_guard (id INTEGER PRIMARY KEY);
            CREATE TABLE commit_check (
                id INTEGER REFERENCES commit_guard(id) DEFERRABLE INITIALLY DEFERRED
            );
            CREATE TRIGGER reject_meeting_commit AFTER INSERT ON meetings BEGIN
                INSERT INTO commit_check VALUES (NEW.history_id);
            END;",
        )
        .unwrap();

        assert!(save_meeting(&mut conn, &history, &args, &args.title).is_err());
        assert!(history
            .search_history(None, 10, None)
            .unwrap()
            .entries
            .is_empty());
        assert!(meeting_list(&conn, "").unwrap().is_empty());
        assert_eq!(history.recordings_dir().read_dir().unwrap().count(), 0);

        conn.execute_batch("DROP TRIGGER reject_meeting_commit;")
            .unwrap();
        let entry = save_meeting(&mut conn, &history, &args, &args.title).unwrap();
        assert!(entry.inserted);
        assert_eq!(meeting_list(&conn, "").unwrap()[0].history_id, entry.id);
    }

    #[test]
    fn meeting_import_retry_replaces_interrupted_audio_and_reuses_committed_capture() {
        let (dir, history, args) = import_fixture();
        let path = dir.path().join("history.db");
        let recording = history.get_audio_file_path(&recording_file_name(&args.capture_id));
        std::fs::write(&recording, "abandoned WAV").unwrap();
        std::fs::write(recording.with_extension("wav.partial"), "partial WAV").unwrap();

        let mut conn = connection(&path).unwrap();
        let entry = save_meeting(&mut conn, &history, &args, &args.title).unwrap();
        assert!(entry.inserted);
        let audio = read_wav_samples(&recording).unwrap();
        assert_eq!(audio.len(), 16);
        assert!((audio[0] - 0.25).abs() < 0.001);
        assert_eq!(history.recordings_dir().read_dir().unwrap().count(), 1);

        drop(conn);
        std::fs::remove_file(&args.path).unwrap();
        let mut conn = connection(&path).unwrap();
        let retried = save_meeting(&mut conn, &history, &args, "Different title").unwrap();
        assert_eq!(retried.id, entry.id);
        assert!(!retried.inserted);
        let page = history.search_history(None, 10, None).unwrap();
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].id, entry.id);
        assert!(page.entries[0].saved);
        let meetings = meeting_list(&conn, "Planning").unwrap();
        assert_eq!(meetings.len(), 1);
        assert_eq!(meetings[0].history_id, entry.id);
        assert_eq!(read_wav_samples(&recording).unwrap(), audio);
    }

    #[test]
    fn meeting_metadata_follows_history_and_is_searchable() {
        let (dir, history, args) = import_fixture();
        let mut conn = connection(&dir.path().join("history.db")).unwrap();
        let entry = save_meeting(&mut conn, &history, &args, &args.title).unwrap();
        conn.execute(
            "UPDATE transcription_history SET transcription_text = 'План запуска' WHERE id = ?1",
            [entry.id],
        )
        .unwrap();
        assert_eq!(
            meeting_list(&conn, "ЗАПУСКА").unwrap()[0].history_id,
            entry.id
        );
        assert!(conn
            .query_row(
                "SELECT saved FROM transcription_history WHERE id = ?1",
                [entry.id],
                |r| r.get::<_, bool>(0)
            )
            .unwrap());
        conn.execute(
            "DELETE FROM transcription_history WHERE id = ?1",
            [entry.id],
        )
        .unwrap();
        assert_eq!(
            conn.query_row("SELECT count(*) FROM meetings", [], |r| r.get::<_, u32>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn notes_require_structured_nonempty_summary() {
        assert!(parse_notes("unstructured").is_err());
        assert!(parse_notes(r#"{"summary":" ","decisions":[],"action_items":[]}"#).is_err());
        assert!(parse_notes(
            "```json\n{\"summary\":\"Plan\",\"decisions\":[],\"action_items\":[]}\n```"
        )
        .is_ok());
    }

    #[test]
    fn real_diarization_fixture_when_available() {
        let (Ok(model), Ok(audio)) = (
            std::env::var("HANDY_TEST_DIARIZER"),
            std::env::var("HANDY_TEST_MEETING_AUDIO"),
        ) else {
            return;
        };
        let turns = diarize(Path::new(&model), Path::new(&audio), &CancelToken::new()).unwrap();
        assert!(
            turns
                .iter()
                .map(|turn| turn.speaker_id)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                >= 2,
            "{turns:?}"
        );
        assert!(turns.iter().any(|turn| turn.start_ms > 0));
    }
}
