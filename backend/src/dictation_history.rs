//! Serialize WAV writes, history commits and tray reads in submission order.
use crate::audio_toolkit::{save_wav_file, verify_wav_file};
use crate::managers::history::HistoryManager;
use crate::settings::{get_settings, with_disk_job_settings, AppSettings};
use log::{error, warn};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::Instant;

type Work = Box<dyn FnOnce() + Send>;

pub(crate) struct DictationHistory {
    pub transcription: String,
    pub post_process: bool,
    pub post_processed_text: Option<String>,
    pub post_process_prompt: Option<String>,
    pub language: Option<crate::language_detection::LanguageDecision>,
    pub save_in_ram: bool,
    pub timed_segments: Option<Vec<crate::managers::transcription::TimedSegment>>,
}

fn ram_limit(settings: &AppSettings) -> Option<usize> {
    settings
        .privacy_mode_ram_only
        .then_some(settings.history_limit)
}

enum Storage {
    Ram(usize),
    Disk(TemporaryWav),
}

#[derive(Clone)]
pub(crate) struct Writer(mpsc::Sender<Work>);

impl Writer {
    pub fn new() -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Work>();
        std::thread::Builder::new()
            .name("dictation-history".into())
            .spawn(move || {
                for work in rx {
                    work();
                }
            })?;
        Ok(Self(tx))
    }

    pub fn enqueue(&self, work: impl FnOnce() + Send + 'static) {
        if self.0.send(Box::new(work)).is_err() {
            error!("Dictation history writer stopped");
        }
    }

    pub fn begin(
        &self,
        app: &crate::runtime::Backend,
        history: Arc<HistoryManager>,
        samples: Arc<Vec<f32>>,
        settings: &AppSettings,
    ) -> Pending {
        let captured = chrono::Utc::now();
        let name = format!(
            "handy-{}.wav",
            captured.timestamp_nanos_opt().unwrap_or_default()
        );
        let path = history.recordings_dir().join(&name);
        let limit = ram_limit(settings);
        let handle = app.clone();
        let storage = self.write_audio(path, samples, move || {
            limit.or_else(|| ram_limit(&get_settings(&handle)))
        });
        Pending {
            writer: self.clone(),
            history,
            name,
            timestamp: captured.timestamp(),
            app: app.clone(),
            storage,
        }
    }

    fn write_audio(
        &self,
        path: PathBuf,
        samples: Arc<Vec<f32>>,
        privacy: impl FnOnce() -> Option<usize> + Send + 'static,
    ) -> mpsc::Receiver<Storage> {
        let (tx, rx) = mpsc::channel();
        self.enqueue(move || {
            with_disk_job_settings(|| {
                if let Some(limit) = privacy() {
                    let _ = tx.send(Storage::Ram(limit));
                    return;
                }
                let started = Instant::now();
                let result = save_wav_file(&path, &samples)
                    .and_then(|()| verify_wav_file(&path, samples.len()));
                let wav = TemporaryWav(Some(path));
                crate::dictation_perf::record("wav", started.elapsed());
                match result {
                    Ok(()) => {
                        let _ = tx.send(Storage::Disk(wav));
                    }
                    Err(e) => error!("Failed to persist WAV: {e:#}"),
                }
            })
        });
        rx
    }

    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        self.enqueue(move || {
            let _ = tx.send(());
        });
        if rx.recv().is_err() {
            error!("History writer stopped before draining its queue");
        }
    }
}

/// Cancellation drops the receiver, discarding even an already written WAV.
struct TemporaryWav(Option<PathBuf>);

impl Drop for TemporaryWav {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            if let Err(e) = std::fs::remove_file(path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    warn!("Could not remove incomplete recording: {e}");
                }
            }
        }
    }
}

pub(crate) struct Pending {
    writer: Writer,
    history: Arc<HistoryManager>,
    name: String,
    timestamp: i64,
    app: crate::runtime::Backend,
    storage: mpsc::Receiver<Storage>,
}

impl Pending {
    pub fn commit(self, entry: DictationHistory) {
        self.writer.enqueue(move || {
            with_disk_job_settings(|| {
                // A switch to RAM-only during decode also discards any provisional WAV.
                let limit = match self.storage.recv() {
                    Ok(Storage::Ram(limit)) => Some(limit),
                    Ok(Storage::Disk(mut wav)) => {
                        let limit = ram_limit(&get_settings(&self.app));
                        if limit.is_none() {
                            // An insert can commit even if subsequent retention fails.
                            wav.0.take();
                        }
                        limit
                    }
                    Err(_) => return,
                };
                if limit.is_some() && !entry.save_in_ram {
                    return;
                }
                let started = Instant::now();
                if let Err(e) = self.history.save_entry(
                    self.name,
                    entry.transcription,
                    entry.post_process,
                    entry.post_processed_text,
                    entry.post_process_prompt,
                    entry.language,
                    entry.timed_segments,
                    limit,
                    self.timestamp,
                ) {
                    error!("Could not save dictation: {e:#}");
                }
                crate::dictation_perf::record("history", started.elapsed());
            })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn flush_waits_for_a_delayed_commit() {
        let writer = Writer::new().unwrap();
        let (tx, rx) = mpsc::channel();
        writer.enqueue(move || {
            std::thread::sleep(Duration::from_millis(3100));
            tx.send(42).unwrap();
        });
        writer.flush();
        assert_eq!(rx.try_recv(), Ok(42));
    }

    #[test]
    fn cancelled_audio_is_removed_before_or_after_write() {
        let writer = Writer::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        let pcm = Arc::new(vec![0.0, 1.0, -1.0]);
        let (release, wait) = mpsc::channel();
        writer.enqueue(move || wait.recv_timeout(Duration::from_secs(2)).unwrap());
        drop(writer.write_audio(path.clone(), pcm.clone(), || None));
        release.send(()).unwrap();
        writer.flush();
        assert!(!path.exists());
        let pending = writer.write_audio(path.clone(), pcm.clone(), || None);
        writer.flush();
        assert_eq!(crate::audio_toolkit::read_wav_samples(&path).unwrap(), *pcm);
        drop(pending);
        assert!(!path.exists());
    }

    #[test]
    fn ram_only_never_creates_a_provisional_recording() {
        let writer = Writer::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private.wav");
        let pending = writer.write_audio(path.clone(), Arc::new(vec![0.5]), || Some(3));
        writer.flush();
        assert!(!path.exists());
        assert!(matches!(pending.try_recv(), Ok(Storage::Ram(3))));
    }

    #[test]
    fn failed_write_cannot_publish_a_history_entry() {
        let writer = Writer::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let failed = writer.write_audio(
            dir.path().join("missing/take.wav"),
            Arc::new(vec![0.5]),
            || None,
        );
        assert!(matches!(
            failed.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }
}
