//! Files handed to Handy from outside the app with `--transcribe <PATH>...`,
//! such as from a file manager's context menu. Each one goes through
//! [`TranscriptionJobManager::transcribe_file`], the path behind History's
//! "Transcribe File" button, so it lands in History the same way.
//!
//! Paths arrive in the single-instance callback, which has to return at once
//! so the file manager never waits, or at cold start before the app is fully
//! up. Both only queue them here. One worker decodes them in turn: a file is
//! decoded whole into memory, so decoding a 20-file selection in parallel
//! could hold gigabytes.
//!
//! Files that arrive without a [`BATCH_GAP`] between them form a batch, and
//! the ones that can't be read share one notice. Explorer launches Handy once
//! per selected file, so a selection arrives as a burst of separate hand-offs.
//!
//! A file can also ask for its transcript as a `.txt` next to it (`--txt`, or
//! the right-click menu with its setting on). That's written when its job
//! finishes, under a free name, never over an existing file.

use crate::cli::CliArgs;
use crate::managers::history::HistoryManager;
use crate::managers::transcription_jobs::{
    TranscriptionJob, TranscriptionJobManager, TranscriptionJobStatus,
};
use crate::notices::{self, Notice, NoticeCode, NoticeSource};
use log::{info, warn};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Manager, Url};
use tauri_specta::Event;

/// How long the worker waits for more files before it ends a batch.
const BATCH_GAP: Duration = Duration::from_secs(3);

/// Managed before the app is built, so a hand-off is never lost; the worker
/// starts in [`start`] once the managers it needs exist.
pub struct FileIntake {
    sender: Sender<Incoming>,
    receiver: Mutex<Option<Receiver<Incoming>>>,
    /// Files sent but not yet queued in History.
    pending: Arc<AtomicUsize>,
    /// History entries whose transcript goes into a `.txt` next to this file.
    /// Held while a file is queued, so its job can't end before it's here.
    txt_targets: Mutex<HashMap<i64, PathBuf>>,
    /// Files of the current batch whose `.txt` couldn't be written.
    txt_failed: Mutex<Vec<String>>,
}

struct Incoming {
    path: PathBuf,
    save_txt: bool,
}

impl FileIntake {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            sender,
            receiver: Mutex::new(Some(receiver)),
            pending: Arc::new(AtomicUsize::new(0)),
            txt_targets: Mutex::new(HashMap::new()),
            txt_failed: Mutex::new(Vec::new()),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether these `--transcribe` arguments want a `.txt` next to each file:
/// `--txt` asks for it, and the right-click menu follows its setting.
pub fn wants_txt(app: &AppHandle, args: &CliArgs) -> bool {
    args.txt || (args.from_context_menu && crate::settings::get_settings(app).context_menu_save_txt)
}

/// Starts the worker. Call once the History and transcription managers are
/// managed.
pub fn start(app: &AppHandle) {
    let intake = app.state::<FileIntake>();
    let Some(receiver) = intake
        .receiver
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
    else {
        return;
    };
    let pending = Arc::clone(&intake.pending);
    let listener = app.clone();
    TranscriptionJob::listen(app, move |event| {
        let TranscriptionJob { entry_id, status } = event.payload;
        if matches!(
            status,
            TranscriptionJobStatus::Finished | TranscriptionJobStatus::Failed { .. }
        ) {
            let app = listener.clone();
            // Off the emitting thread: the lookup can wait on a file being
            // queued, and it reads History with block_on.
            if let Err(e) = thread::Builder::new()
                .name("file-intake-txt".into())
                .spawn(move || job_ended(&app, entry_id, status))
            {
                warn!("Failed to start the .txt writer: {e}");
            }
        }
    });
    let app = app.clone();
    if let Err(e) = thread::Builder::new()
        .name("file-intake".into())
        .spawn(move || run(&app, &receiver, &pending))
    {
        log::error!("Failed to start the file intake thread: {e}");
    }
}

/// Queues `--transcribe` arguments. `cwd` is where they were given, for
/// relative paths. With `save_txt`, each transcript is also saved next to its
/// file. Returns at once.
pub fn submit(app: &AppHandle, args: &[PathBuf], cwd: Option<&Path>, save_txt: bool) {
    let Some(intake) = app.try_state::<FileIntake>() else {
        warn!("File intake isn't managed; dropping {} file(s)", args.len());
        return;
    };
    for arg in args {
        let path = resolve(arg, cwd);
        info!("Received file to transcribe: {}", path.display());
        intake.pending.fetch_add(1, Ordering::AcqRel);
        if intake.sender.send(Incoming { path, save_txt }).is_err() {
            intake.pending.fetch_sub(1, Ordering::AcqRel);
            warn!("File intake thread is gone; dropping a file");
        }
    }
    crate::tray::refresh_tray_icon(app);
}

/// Whether files are waiting to be decoded and queued.
pub fn busy(app: &AppHandle) -> bool {
    app.try_state::<FileIntake>()
        .is_some_and(|intake| intake.pending.load(Ordering::Acquire) > 0)
}

fn run(app: &AppHandle, receiver: &Receiver<Incoming>, pending: &AtomicUsize) {
    let intake = app.state::<FileIntake>();
    while let Ok(first) = receiver.recv() {
        lock(&intake.txt_failed).clear();
        let mut failed: Vec<String> = Vec::new();
        let mut next = Some(first);
        while let Some(Incoming { path, save_txt }) = next {
            let jobs = app.state::<Arc<TranscriptionJobManager>>();
            let mut targets = save_txt.then(|| lock(&intake.txt_targets));
            let queued = jobs.transcribe_file(path.clone());
            if let (Some(targets), Ok(entry)) = (targets.as_mut(), queued.as_ref()) {
                targets.insert(entry.id, path.clone());
            }
            drop(targets);
            if let Err(e) = queued {
                warn!("Couldn't queue {} for transcription: {e}", path.display());
                failed.push(display_name(&path));
                let detail = match failed.as_slice() {
                    [name] => format!("{name}: {e}"),
                    names => names.join(", "),
                };
                notices::raise(
                    app,
                    Notice::new(NoticeCode::FileUnreadable, NoticeSource::Import)
                        .with_detail(detail),
                );
            }
            // After transcribe_file, so a queued job already holds the tray's
            // busy icon and it doesn't flicker.
            if pending.fetch_sub(1, Ordering::AcqRel) == 1 {
                crate::tray::refresh_tray_icon(app);
            }
            next = match receiver.recv_timeout(BATCH_GAP) {
                Ok(path) => Some(path),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
        }
        if failed.is_empty() {
            notices::clear(app, NoticeSource::Import);
        }
    }
}

/// Writes a finished file's transcript next to it, if it asked for that.
fn job_ended(app: &AppHandle, entry_id: i64, status: TranscriptionJobStatus) {
    let intake = app.state::<FileIntake>();
    let Some(source) = lock(&intake.txt_targets).remove(&entry_id) else {
        return;
    };
    if status != TranscriptionJobStatus::Finished {
        return;
    }
    let hm = app.state::<Arc<HistoryManager>>();
    let entry = match tauri::async_runtime::block_on(hm.get_entry_by_id(entry_id)) {
        Ok(Some(entry)) => entry,
        Ok(None) => return, // Deleted from History meanwhile.
        Err(e) => {
            warn!("Couldn't read history entry {entry_id}: {e}");
            return;
        }
    };
    let text = entry
        .post_processed_text
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(entry.transcription_text);
    // A cancelled job ends as Finished too, with no text.
    if text.trim().is_empty() {
        return;
    }
    match write_next_to(&source, &text) {
        Ok(path) => info!("Saved the transcript to {}", path.display()),
        Err(e) => {
            warn!(
                "Couldn't save the transcript next to {}: {e}",
                source.display()
            );
            let mut failed = lock(&intake.txt_failed);
            failed.push(display_name(&source));
            let detail = match failed.as_slice() {
                [name] => format!("{name}: {e}"),
                names => names.join(", "),
            };
            notices::raise(
                app,
                Notice::new(NoticeCode::TranscriptNotSaved, NoticeSource::Export)
                    .with_detail(detail),
            );
        }
    }
}

/// Writes `text` to `<stem>.txt` beside `source`, or `<stem> (1).txt` and so
/// on if that's taken. Never replaces a file. Returns the path written.
fn write_next_to(source: &Path, text: &str) -> io::Result<PathBuf> {
    let dir = source.parent().unwrap_or(Path::new(""));
    let stem = source.file_stem().unwrap_or(source.as_os_str());
    for n in 0..1000 {
        let mut name = OsString::from(stem);
        if n > 0 {
            name.push(format!(" ({n})"));
        }
        name.push(".txt");
        let path = dir.join(name);
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let mut contents = text.trim_end().to_owned();
        contents.push('\n');
        if let Err(e) = file.write_all(contents.as_bytes()) {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        return Ok(path);
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many transcripts with this name",
    ))
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Turns a `file://` URI (some Linux file managers pass them) into a path, and
/// a relative path into one under `cwd`.
fn resolve(arg: &Path, cwd: Option<&Path>) -> PathBuf {
    if let Some(uri) = arg.to_str().filter(|s| {
        s.get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
    }) {
        match Url::parse(uri).map(|url| url.to_file_path()) {
            Ok(Ok(path)) => return path,
            _ => warn!("Not a local file URI: {uri}"),
        }
    }
    match cwd {
        Some(cwd) if arg.is_relative() => cwd.join(arg),
        _ => arg.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_absolute_paths() {
        let abs = std::env::temp_dir().join("a b.mp3");
        assert_eq!(resolve(&abs, Some(Path::new("elsewhere"))), abs);
    }

    #[test]
    fn joins_relative_paths_to_cwd() {
        let cwd = std::env::temp_dir();
        assert_eq!(
            resolve(Path::new("clip.mp4"), Some(&cwd)),
            cwd.join("clip.mp4")
        );
        assert_eq!(
            resolve(Path::new("clip.mp4"), None),
            PathBuf::from("clip.mp4")
        );
    }

    #[cfg(unix)]
    #[test]
    fn decodes_file_uris() {
        assert_eq!(
            resolve(Path::new("file:///tmp/My%20Talk%20%C3%A9.webm"), None),
            PathBuf::from("/tmp/My Talk é.webm")
        );
        assert_eq!(
            resolve(Path::new("FILE://localhost/tmp/a.mp3"), None),
            PathBuf::from("/tmp/a.mp3")
        );
    }

    #[cfg(windows)]
    #[test]
    fn decodes_file_uris() {
        assert_eq!(
            resolve(Path::new("file:///C:/Users/me/My%20Talk.mp3"), None),
            PathBuf::from(r"C:\Users\me\My Talk.mp3")
        );
    }

    #[test]
    fn writes_txt_next_to_the_file_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("handy-txt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("lecture.final.mp4");

        let first = write_next_to(&source, "Hello there.  \n").unwrap();
        assert_eq!(first, dir.join("lecture.final.txt"));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "Hello there.\n");

        let second = write_next_to(&source, "Again").unwrap();
        assert_eq!(second, dir.join("lecture.final (1).txt"));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "Hello there.\n");
        assert_eq!(
            write_next_to(&source, "Third").unwrap(),
            dir.join("lecture.final (2).txt")
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reports_a_folder_it_cant_write_to() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("handy-txt-ro-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = write_next_to(&dir.join("talk.mp3"), "text");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    }

    // On Windows a host maps to a UNC path, which is fine to pass on.
    #[cfg(unix)]
    #[test]
    fn leaves_remote_uris_alone() {
        let remote = Path::new("file://server.example/share/a.mp3");
        assert_eq!(resolve(remote, None), remote);
    }
}
