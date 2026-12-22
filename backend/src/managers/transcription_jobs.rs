//! Background transcriptions (a file, or an entry transcribed again), one at
//! a time in chunks that yield to dictation. Progress is kept in memory.

pub(crate) mod imports;

use crate::runtime::Backend as EngineContext;
use anyhow::{anyhow, Result};
use log::{error, info, warn};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{HashSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;
use tokio::sync::watch;

use crate::actions::process_transcription_output;
use crate::audio_toolkit::audio::{
    decode_audio_file_until, decode_watched_audio_file_until, Recording,
};
use crate::managers::history::{DiskJobsPaused, HistoryEntry, HistoryManager, WatchedImport};
use crate::managers::transcription::{
    panic_payload_message, ChunkControl, Transcription, TranscriptionManager,
};
use crate::notices::{self, Notice, NoticeCode, NoticeSource};

/// How often a waiting chunk checks whether dictation has finished.
const DICTATION_POLL: Duration = Duration::from_millis(200);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TranscriptionJobStatus {
    /// Waiting behind another job.
    Queued,
    /// `percent` of the audio is transcribed.
    Running {
        percent: u8,
    },
    /// The entry has its new text.
    Finished,
    Cancelled,
    Failed {
        error: String,
    },
}

/// A background transcription of one History entry.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TranscriptionJob {
    pub entry_id: i64,
    pub status: TranscriptionJobStatus,
}

struct Running {
    entry_id: i64,
    cancelled: watch::Sender<bool>,
    percent: u8,
}

#[derive(Default)]
struct Jobs {
    /// Entry ids waiting to be transcribed again. They go before files:
    /// someone is waiting on them.
    retries: VecDeque<i64>,
    /// Entry ids of files waiting to be transcribed.
    files: VecDeque<i64>,
    running: Option<Running>,
}

impl Jobs {
    fn has(&self, entry_id: i64) -> bool {
        self.running
            .as_ref()
            .is_some_and(|r| r.entry_id == entry_id)
            || self.retries.contains(&entry_id)
            || self.files.contains(&entry_id)
    }

    fn is_idle(&self) -> bool {
        self.running.is_none() && self.retries.is_empty() && self.files.is_empty()
    }

    /// Drops the entry from the queues; whether it was in one.
    fn unqueue(&mut self, entry_id: i64) -> bool {
        let before = self.retries.len() + self.files.len();
        self.retries.retain(|&id| id != entry_id);
        self.files.retain(|&id| id != entry_id);
        self.retries.len() + self.files.len() != before
    }

    fn revoke_running(&self, entry_id: i64) {
        if let Some(running) = self.running.as_ref().filter(|r| r.entry_id == entry_id) {
            running.cancelled.send_replace(true);
        }
    }

    fn revoke_folder(&mut self, affected: &HashSet<i64>) -> Vec<i64> {
        if let Some(running) = self.running.as_ref() {
            if affected.contains(&running.entry_id) {
                running.cancelled.send_replace(true);
            }
        }
        let mut cancelled = Vec::new();
        for queue in [&mut self.retries, &mut self.files] {
            queue.retain(|id| {
                if affected.contains(id) {
                    cancelled.push(*id);
                    false
                } else {
                    true
                }
            });
        }
        cancelled
    }

    fn next(&mut self, private: bool) -> Option<(i64, bool)> {
        if private {
            return None;
        }
        self.retries
            .pop_front()
            .map(|id| (id, true))
            .or_else(|| self.files.pop_front().map(|id| (id, false)))
    }

    fn requeue_interrupted(&mut self, entry_id: i64, retry: bool) {
        if retry {
            self.retries.push_front(entry_id);
        } else {
            self.files.push_front(entry_id);
        }
    }
}

pub struct TranscriptionJobManager {
    app: EngineContext,
    jobs: Mutex<Jobs>,
    wake: Condvar,
}

impl TranscriptionJobManager {
    /// Starts the thread that runs the jobs.
    pub fn new(app: &EngineContext) -> Arc<Self> {
        let history = app.state::<Arc<HistoryManager>>();
        let mut files = history.recover_watched_jobs().unwrap_or_else(|error| {
            warn!("Could not recover watched transcription jobs: {error}");
            VecDeque::new()
        });
        match history.recover_pending_meeting_jobs() {
            Ok(meetings) => {
                for id in meetings {
                    if !files.contains(&id) {
                        files.push_back(id);
                    }
                }
            }
            Err(error) => warn!("Could not recover meeting transcription jobs: {error}"),
        }
        let jobs = Jobs {
            files,
            ..Jobs::default()
        };
        app.state::<Arc<TranscriptionManager>>().set_job_active(
            !jobs.is_idle() && !crate::settings::get_settings(app).privacy_mode_ram_only,
        );
        let manager = Arc::new(Self {
            app: app.clone(),
            jobs: Mutex::new(jobs),
            wake: Condvar::new(),
        });
        let runner = Arc::clone(&manager);
        thread::Builder::new()
            .name("transcription-jobs".into())
            .spawn(move || runner.run_jobs())
            .expect("Failed to start the transcription job thread");
        manager.start_folder_watcher();
        manager
    }

    fn lock(&self) -> MutexGuard<'_, Jobs> {
        self.jobs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Decodes `path` into a recording, then adds it to History and queues
    /// it. The recording exists first, so no entry is ever without audio.
    pub fn transcribe_file(&self, path: PathBuf) -> Result<HistoryEntry> {
        let hm = self.app.state::<Arc<HistoryManager>>();
        let privacy = crate::settings::privacy_changes(&self.app);
        let allowed = || !privacy.has_changed().unwrap_or(true);
        hm.ensure_disk_jobs_allowed()?;
        let mut samples = decode_import(&path, None, allowed)?.ok_or(DiskJobsPaused)?;
        let staged = samples
            .stage(hm.recordings_dir(), allowed)?
            .ok_or(DiskJobsPaused)?;

        let file_name = format!(
            "handy-file-{}.wav",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        );
        let source_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let entry = crate::settings::with_disk_job_settings(|| {
            if !allowed() {
                return Err(DiskJobsPaused.into());
            }
            hm.save_file_entry(file_name, source_name, staged)
        })?;
        info!("Queued file transcription for history entry {}", entry.id);
        self.queue_saved_file(entry.id);
        Ok(entry)
    }

    pub(crate) fn active_jobs(&self) -> Vec<TranscriptionJob> {
        let jobs = self.lock();
        let queued = jobs
            .retries
            .iter()
            .chain(&jobs.files)
            .map(|&entry_id| TranscriptionJob {
                entry_id,
                status: TranscriptionJobStatus::Queued,
            });
        let running = jobs
            .running
            .iter()
            .filter(|running| !*running.cancelled.borrow())
            .map(|running| TranscriptionJob {
                entry_id: running.entry_id,
                status: TranscriptionJobStatus::Running {
                    percent: running.percent,
                },
            });
        queued.chain(running).collect()
    }

    fn import_entry(&self, path: &Path, watched: Option<WatchedImport<'_>>) -> Result<bool> {
        let history = self.app.state::<Arc<HistoryManager>>();
        // Stop Watching must see both the row and its queued job, or neither.
        let mut jobs = self.lock();
        if let Some(entry) = history.queue_file_entry(path, watched)? {
            self.enqueue(&mut jobs, entry.id, false);
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) fn queue_saved_file(&self, id: i64) {
        self.queue(id, false);
    }

    /// Queues the entry to be transcribed again from its recording, ahead
    /// of any file.
    pub fn retry(&self, entry_id: i64) -> Result<()> {
        self.app
            .state::<Arc<HistoryManager>>()
            .ensure_disk_jobs_allowed()?;
        if entry_id <= 0 {
            return Err(anyhow!("This entry has no stored audio"));
        }
        self.queue(entry_id, true);
        Ok(())
    }

    /// Queues the entry to be transcribed from its recording, unless it
    /// already is.
    fn queue(&self, entry_id: i64, retry: bool) {
        self.enqueue(&mut self.lock(), entry_id, retry);
    }

    fn enqueue(&self, jobs: &mut Jobs, entry_id: i64, retry: bool) {
        if jobs.has(entry_id) {
            return;
        }
        let was_idle = jobs.is_idle();
        if retry {
            jobs.retries.push_back(entry_id);
        } else {
            jobs.files.push_back(entry_id);
        }
        self.sync_job_active(jobs);
        self.emit(entry_id, TranscriptionJobStatus::Queued);
        if was_idle {
            crate::tray::update_tray_menu(&self.app);
        }
        self.wake.notify_one();
    }

    /// Stops the entry's job: a queued one is dropped, a running one stops
    /// before its next chunk.
    pub fn cancel(&self, entry_id: i64) -> Result<()> {
        if entry_id <= 0 {
            return Ok(());
        }
        let (was_queued, idle, saved) = {
            let mut jobs = self.lock();
            let was_queued = jobs.unqueue(entry_id);
            jobs.revoke_running(entry_id);
            let saved =
                self.persist_outcome(entry_id, &TranscriptionJobStatus::Cancelled, !was_queued);
            self.sync_job_active(&jobs);
            (was_queued, jobs.is_idle(), saved)
        };
        // A running job reports its own end from the job loop; a queued one
        // never reaches it, so it is reported here.
        if was_queued {
            self.refresh_after_cancel(idle);
            if saved.is_ok() {
                self.emit(entry_id, TranscriptionJobStatus::Cancelled);
            }
        }
        saved
    }

    fn refresh_after_cancel(&self, idle: bool) {
        if idle && !crate::tray::dictation_in_progress(&self.app) {
            self.app
                .state::<Arc<TranscriptionManager>>()
                .maybe_unload_immediately("background transcription");
        }
        crate::tray::update_tray_menu(&self.app);
    }

    /// Keeps the model held while jobs can use it.
    fn sync_job_active(&self, jobs: &Jobs) {
        self.app
            .state::<Arc<TranscriptionManager>>()
            .set_job_active(jobs.running.is_some() || (!jobs.is_idle() && !self.is_private()));
    }

    fn is_private(&self) -> bool {
        crate::settings::get_settings(&self.app).privacy_mode_ram_only
    }

    fn emit(&self, entry_id: i64, status: TranscriptionJobStatus) {
        if let Err(e) = self
            .app
            .emit("transcription-job", TranscriptionJob { entry_id, status })
        {
            error!("Failed to emit transcription job event: {}", e);
        }
    }

    fn persist_outcome(
        &self,
        entry_id: i64,
        status: &TranscriptionJobStatus,
        only_recoverable_watch: bool,
    ) -> Result<()> {
        self.app.state::<Arc<HistoryManager>>().record_job_outcome(
            entry_id,
            status,
            only_recoverable_watch,
        )
    }

    fn run_jobs(&self) {
        loop {
            let (control, retry) = self.wait_for_job();
            let entry_id = control.entry_id;
            self.emit(entry_id, TranscriptionJobStatus::Running { percent: 0 });

            // A panic fails only this job; the rest of the loop still has to
            // run, or the model would stay held and the queue stuck.
            let result = catch_unwind(AssertUnwindSafe(|| self.run_job(&control)))
                .unwrap_or_else(|payload| Err(crashed(payload.as_ref())));

            let (status, inactive) = {
                let mut jobs = self.lock();
                let mut status = control.outcome(&result);
                if matches!(
                    status,
                    TranscriptionJobStatus::Failed { .. } | TranscriptionJobStatus::Cancelled
                ) {
                    if let Err(error) = self.persist_outcome(entry_id, &status, false) {
                        if error.is::<DiskJobsPaused>() {
                            status = TranscriptionJobStatus::Queued;
                        } else {
                            warn!("Could not save job outcome for entry {entry_id}: {error}");
                        }
                    }
                }
                if status == TranscriptionJobStatus::Queued {
                    jobs.requeue_interrupted(entry_id, retry);
                }
                jobs.running = None;
                self.sync_job_active(&jobs);
                (status, jobs.is_idle() || self.is_private())
            };
            match (&status, result) {
                (TranscriptionJobStatus::Failed { error }, _) => {
                    warn!("Transcription of history entry {entry_id} failed: {error}");
                    notices::raise(
                        &self.app,
                        Notice::new(NoticeCode::FileTranscriptionFailed, NoticeSource::File)
                            .with_detail(error.clone()),
                    );
                }
                (
                    _,
                    Ok(JobEnd::Finished {
                        post_process_failed,
                    }),
                ) => {
                    // Clear first, so the warning about this job survives it.
                    notices::clear(&self.app, NoticeSource::File);
                    if post_process_failed {
                        notices::raise(
                            &self.app,
                            Notice::new(NoticeCode::FilePostProcessFailed, NoticeSource::File),
                        );
                    }
                }
                _ => {}
            }
            let tm = self.app.state::<Arc<TranscriptionManager>>();
            if inactive {
                // A dictation under way unloads the model itself when it ends.
                if !crate::tray::dictation_in_progress(&self.app) {
                    tm.maybe_unload_immediately("background transcription");
                }
                crate::tray::update_tray_menu(&self.app);
            }
            self.emit(entry_id, status);
        }
    }

    fn wait_for_job(&self) -> (Control<'_>, bool) {
        let mut jobs = self.lock();
        loop {
            let privacy = crate::settings::privacy_changes(&self.app);
            let private = self.is_private();
            if let Some((entry_id, retry)) = jobs.next(private) {
                let (cancelled, receiver) = watch::channel(false);
                jobs.running = Some(Running {
                    entry_id,
                    cancelled,
                    percent: 0,
                });
                self.sync_job_active(&jobs);
                let control = Control {
                    manager: self,
                    entry_id,
                    cancelled: receiver,
                    privacy,
                    percent: Cell::new(0),
                };
                return (control, retry);
            }
            jobs = if jobs.is_idle() {
                self.wake
                    .wait(jobs)
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            } else {
                // Settings changes do not signal this queue. Poll only when
                // there is paused work to resume.
                self.wake
                    .wait_timeout(jobs, DICTATION_POLL)
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .0
            };
        }
    }

    fn run_job(&self, control: &Control<'_>) -> Result<JobEnd> {
        let entry_id = control.entry_id;
        let hm = Arc::clone(&self.app.state::<Arc<HistoryManager>>());
        hm.ensure_disk_jobs_allowed()?;
        let tm = Arc::clone(&self.app.state::<Arc<TranscriptionManager>>());
        let entry = crate::runtime::block_on(hm.get_entry_by_id(entry_id))?
            .ok_or_else(|| anyhow!("History entry {} not found", entry_id))?;
        hm.ensure_job_watch_enabled(entry_id)?;
        if !control.proceed() {
            return Ok(JobEnd::Cancelled);
        }
        let samples = if entry.audio_pending {
            let source = hm.import_source(entry.id)?;
            let Some(mut samples) =
                decode_import(&source.path, source.watch_revision.as_deref(), || {
                    control.allowed()
                })?
            else {
                return Ok(JobEnd::Cancelled);
            };
            if !control.proceed() {
                return Ok(JobEnd::Cancelled);
            }
            let Some(staged) = samples.stage(hm.recordings_dir(), || control.allowed())? else {
                return Ok(JobEnd::Cancelled);
            };
            let _jobs = self.lock();
            crate::settings::with_disk_job_settings(|| {
                if !control.allowed() {
                    return Err(DiskJobsPaused.into());
                }
                hm.attach_import_audio(&entry, staged)
            })?;
            samples
        } else {
            Recording::open(hm.get_audio_file_path(&entry.file_name))
                .map_err(|e| anyhow!("Failed to load audio: {}", e))?
        };
        if samples.len() == 0 {
            return Err(anyhow!("Recording has no audio samples"));
        }
        hm.ensure_job_watch_enabled(entry_id)?;

        let Some(Transcription {
            text,
            language,
            matched_whole_snippet,
            timed_segments,
            ..
        }) = tm.transcribe_in_chunks(samples, control)?
        else {
            return Ok(JobEnd::Cancelled);
        };
        if text.is_empty() {
            return Err(anyhow!("Recording contains no speech"));
        }
        if !control.proceed() {
            return Ok(JobEnd::Cancelled);
        }
        hm.ensure_job_watch_enabled(entry_id)?;

        let processed = crate::runtime::block_on(process_transcription_output(
            &self.app,
            &text,
            entry.post_process_requested && !matched_whole_snippet,
        ));
        // Serialize cancel with the final result commit.
        let _jobs = self.lock();
        if !control.allowed() {
            return Ok(JobEnd::Cancelled);
        }
        let post_process_failed = processed.post_process_failed;
        hm.update_transcription(
            entry.id,
            text,
            processed.post_processed_text,
            processed.post_process_prompt,
            language,
            timed_segments,
        )?;
        Ok(JobEnd::Finished {
            post_process_failed,
        })
    }
}

fn decode_import(
    path: &Path,
    watch_revision: Option<&str>,
    proceed: impl Fn() -> bool,
) -> Result<Option<Recording>> {
    // A malformed file may panic the decoder.
    let samples = catch_unwind(AssertUnwindSafe(|| match watch_revision {
        Some(expected) => {
            let (revision, hash) = expected
                .rsplit_once(':')
                .ok_or_else(|| anyhow!("Invalid watched import revision"))?;
            decode_watched_audio_file_until(path, hash, proceed, |metadata| {
                imports::verify_watch_revision(metadata, revision)
            })
        }
        None => decode_audio_file_until(path, proceed),
    }))
    .unwrap_or_else(|payload| {
        Err(anyhow!(
            "Failed to read the file: {}",
            panic_payload_message(payload.as_ref())
        ))
    })?;
    if samples.as_ref().is_some_and(|audio| audio.len() == 0) {
        return Err(anyhow!("The file has no audio"));
    }
    Ok(samples)
}

/// A cancelled job changes no notices.
enum JobEnd {
    Finished { post_process_failed: bool },
    Cancelled,
}

fn crashed(payload: &(dyn std::any::Any + Send)) -> anyhow::Error {
    anyhow!("Transcription crashed: {}", panic_payload_message(payload))
}

struct Control<'a> {
    manager: &'a TranscriptionJobManager,
    entry_id: i64,
    cancelled: watch::Receiver<bool>,
    privacy: watch::Receiver<()>,
    /// The last percent reported; the job starts at 0.
    percent: Cell<u8>,
}

impl Control<'_> {
    fn allowed(&self) -> bool {
        !self.paused() && !*self.cancelled.borrow()
    }

    fn paused(&self) -> bool {
        self.manager.is_private() || self.privacy.has_changed().unwrap_or(true)
    }

    fn outcome(&self, result: &Result<JobEnd>) -> TranscriptionJobStatus {
        match result {
            Ok(JobEnd::Finished { .. }) => TranscriptionJobStatus::Finished,
            _ if *self.cancelled.borrow() => TranscriptionJobStatus::Cancelled,
            _ if self.paused()
                || result
                    .as_ref()
                    .is_err_and(|error| error.is::<DiskJobsPaused>()) =>
            {
                TranscriptionJobStatus::Queued
            }
            Err(error) => TranscriptionJobStatus::Failed {
                error: error.to_string(),
            },
            _ => TranscriptionJobStatus::Cancelled,
        }
    }
}

impl ChunkControl for Control<'_> {
    fn proceed(&self) -> bool {
        // Dictation goes first: wait out a recording and its transcription.
        loop {
            if !self.allowed() {
                return false;
            }
            if !crate::tray::dictation_in_progress(&self.manager.app) {
                return true;
            }
            thread::sleep(DICTATION_POLL);
        }
    }

    fn cancellation(&self) -> Option<watch::Receiver<bool>> {
        Some(self.cancelled.clone())
    }

    fn progress(&self, done: usize, total: usize) {
        // The chunk a cancel caught still finishes; don't report it as running.
        if !self.allowed() {
            return;
        }
        let percent = (done * 100 / total.max(1)).min(100) as u8;
        if self.percent.replace(percent) == percent {
            return;
        }
        if let Some(running) = self.manager.lock().running.as_mut() {
            running.percent = percent;
        }
        self.manager
            .emit(self.entry_id, TranscriptionJobStatus::Running { percent });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{backend_with_settings_path, persist_settings, AppSettings};

    #[test]
    fn stop_watching_revokes_active_dispatch_and_removes_only_its_jobs() {
        let (sender, cancelled) = watch::channel(false);
        let app = crate::settings::backend_with_settings(AppSettings::default());
        app.manage(crate::tray::TrayState::new());
        let manager = TranscriptionJobManager {
            app,
            jobs: Mutex::new(Jobs {
                retries: VecDeque::from([2, 3]),
                files: VecDeque::from([4, 5]),
                running: Some(Running {
                    entry_id: 1,
                    cancelled: sender,
                    percent: 0,
                }),
                ..Jobs::default()
            }),
            wake: Condvar::new(),
        };
        let control = Control {
            manager: &manager,
            entry_id: 1,
            cancelled,
            privacy: crate::settings::privacy_changes(&manager.app),
            percent: Cell::new(0),
        };
        let dispatch = control.cancellation().unwrap();
        assert!(control.proceed());
        assert!(!*dispatch.borrow());

        assert_eq!(
            manager.lock().revoke_folder(&HashSet::from([1, 2, 4])),
            [2, 4]
        );

        assert!(!control.proceed());
        assert!(dispatch.has_changed().unwrap());
        assert!(*dispatch.borrow());
        assert_eq!(
            manager
                .active_jobs()
                .iter()
                .map(|job| job.entry_id)
                .collect::<Vec<_>>(),
            [3, 5]
        );
    }

    #[test]
    fn ram_only_pauses_an_attempt_and_preserves_queue_priority_on_resume() {
        let temporary = tempfile::tempdir().unwrap();
        let mut settings = AppSettings::default();
        let app =
            backend_with_settings_path(settings.clone(), &temporary.path().join("settings.json"));
        app.manage(crate::tray::TrayState::new());
        let manager = TranscriptionJobManager {
            app,
            jobs: Mutex::new(Jobs {
                retries: VecDeque::from([1, 2]),
                files: VecDeque::from([3]),
                ..Jobs::default()
            }),
            wake: Condvar::new(),
        };
        let (sender, cancelled) = watch::channel(false);
        let control = Control {
            manager: &manager,
            entry_id: 1,
            cancelled,
            privacy: crate::settings::privacy_changes(&manager.app),
            percent: Cell::new(0),
        };
        assert!(control.proceed());
        let interrupted = manager.lock().next(false).unwrap();
        settings.privacy_mode_ram_only = true;
        persist_settings(&manager.app, &settings).unwrap();
        let mut jobs = manager.lock();
        assert_eq!(jobs.next(manager.is_private()), None);

        settings.privacy_mode_ram_only = false;
        persist_settings(&manager.app, &settings).unwrap();
        assert!(!control.proceed());
        assert!(!*sender.borrow());
        assert_eq!(
            control.outcome(&Err(anyhow!("Pending HTTP request was revoked"))),
            TranscriptionJobStatus::Queued
        );
        jobs.requeue_interrupted(interrupted.0, interrupted.1);
        assert_eq!(jobs.next(manager.is_private()), Some((1, true)));
        assert_eq!(jobs.next(manager.is_private()), Some((2, true)));
        assert_eq!(jobs.next(manager.is_private()), Some((3, false)));
    }
}
