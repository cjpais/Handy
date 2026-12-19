//! Serialize WAV writes, history commits and tray reads in submission order.
use crate::audio_toolkit::{save_wav_file, verify_wav_file};
use crate::managers::history::HistoryManager;
use crate::managers::transcription::Transcription;
use log::{error, warn};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::Instant;

type Work = Box<dyn FnOnce() + Send>;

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
        history: Arc<HistoryManager>,
        samples: Arc<Vec<f32>>,
        post_process: bool,
        session: u64,
    ) -> Pending {
        let captured = chrono::Utc::now();
        let name = format!("handy-{}-{session}.wav", captured.timestamp_micros());
        let path = history.recordings_dir().join(&name);
        let wav = self.write_audio(path, samples);
        Pending {
            writer: self.clone(),
            history,
            name,
            timestamp: captured.timestamp(),
            post_process,
            wav,
        }
    }

    fn write_audio(&self, path: PathBuf, samples: Arc<Vec<f32>>) -> mpsc::Receiver<TemporaryWav> {
        let (tx, rx) = mpsc::channel();
        self.enqueue(move || {
            let started = Instant::now();
            let result =
                save_wav_file(&path, &samples).and_then(|()| verify_wav_file(&path, samples.len()));
            let wav = TemporaryWav(Some(path));
            crate::dictation_perf::record("wav", started.elapsed());
            match result {
                Ok(()) => {
                    let _ = tx.send(wav);
                }
                Err(e) => error!("Failed to persist WAV: {e:#}"),
            }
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
    post_process: bool,
    wav: mpsc::Receiver<TemporaryWav>,
}

impl Pending {
    pub fn commit(
        self,
        transcript: Transcription,
        processed: Option<String>,
        prompt: Option<String>,
    ) {
        self.writer.enqueue(move || {
            // The preceding WAV job already finished. A closed channel means it failed.
            let Ok(mut wav) = self.wav.recv() else { return };
            // An insert can commit even if subsequent retention fails.
            wav.0.take();
            let started = Instant::now();
            if let Err(e) = self.history.save_entry(
                self.name,
                transcript.text,
                self.post_process,
                processed,
                prompt,
                transcript.language,
                self.timestamp,
            ) {
                error!("Could not save dictation: {e:#}");
            }
            crate::dictation_perf::record("history", started.elapsed());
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
        drop(writer.write_audio(path.clone(), pcm.clone()));
        release.send(()).unwrap();
        writer.flush();
        assert!(!path.exists());
        let pending = writer.write_audio(path.clone(), pcm.clone());
        writer.flush();
        assert_eq!(crate::audio_toolkit::read_wav_samples(&path).unwrap(), *pcm);
        drop(pending);
        assert!(!path.exists());
    }

    #[test]
    fn failed_write_cannot_publish_a_history_entry() {
        let writer = Writer::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let failed = writer.write_audio(dir.path().join("missing/take.wav"), Arc::new(vec![0.5]));
        assert!(matches!(
            failed.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }
}
