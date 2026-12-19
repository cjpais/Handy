//! A recording's live decode: a stream the model decodes as audio arrives,
//! or long-form chunks decoded as the recording goes.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use log::{debug, error, info};
use transcribe_cpp::StreamOptions;

use super::chunked::{ChunkSetup, ChunkedDecode, PendingSetup};
use super::policy::LiveDecode;
use super::{
    emit_stream_text, join_chunks, lock_perf, PreviewScript, RunOutcome, RunSetup,
    StreamFinalizeReply, StreamPerf, TranscriptionManager, MAX_FEED_SAMPLES,
};
use crate::audio_toolkit::OutputLanguageEvidence;
use crate::engine_supervisor::{EngineError, LoadedInfo, StreamHandle, StreamProgress};
use crate::settings::{get_settings, AppSettings};

/// One recording's live decode.
pub(super) struct LiveSession<'a> {
    decoder: LiveDecoder<'a>,
    captured_samples: usize,
}

enum LiveDecoder<'a> {
    /// With the run setup its result finishes with.
    Stream(StreamSession<'a>, Box<RunSetup>),
    /// Its setup is resolved by its first chunk.
    Chunked(Box<ChunkedDecode<'a>>),
}

/// A decoded text and the language the model detected in it, if any.
type Decoded = (String, Option<String>);

impl<'a> LiveSession<'a> {
    /// Begins the live decode `mode` picks on the loaded model. `None` when
    /// there is none or it couldn't begin: the recording is then transcribed
    /// in batch when it stops.
    pub(super) fn begin(
        tm: &'a TranscriptionManager,
        mode: LiveDecode,
        info: &LoadedInfo,
        model_id: &str,
    ) -> Option<Self> {
        if mode == LiveDecode::None {
            return None;
        }
        // The same run setup as the batch path: task + language gated
        // against what the model actually advertises.
        let settings = get_settings(&tm.app_handle);
        let plan = tm.language_plan(&settings, model_id, info);
        let decoder = match mode {
            LiveDecode::None => unreachable!("returned above"),
            LiveDecode::Stream => {
                // A stream's language is fixed before any audio, so it can't
                // be detected; a detect plan falls back.
                let setup = tm.setup_for(info, &settings, &plan, &[]);
                let stream = StreamSession::begin(tm, info, &settings, &setup, model_id)?;
                LiveDecoder::Stream(stream, Box::new(setup))
            }
            LiveDecode::Chunked => {
                info!("Live long-form chunking started (model '{}')", model_id);
                let backend = settings.vad_backend;
                LiveDecoder::Chunked(Box::new(ChunkedDecode::new(
                    tm,
                    tm.engine.cancel_mark(),
                    ChunkSetup::Pending(Box::new(PendingSetup {
                        plan,
                        info: info.clone(),
                        settings,
                    })),
                    model_id,
                    backend,
                )))
            }
        };
        Some(Self {
            decoder,
            captured_samples: 0,
        })
    }

    pub(super) fn feed(&mut self, pcm: Vec<f32>) {
        self.captured_samples += pcm.len();
        match &mut self.decoder {
            LiveDecoder::Stream(stream, _) => stream.feed(pcm),
            LiveDecoder::Chunked(chunks) => chunks.push(pcm),
        }
    }

    /// The live result; `None` to transcribe the recording in batch instead.
    /// `recorded_samples` is the whole recording's length.
    pub(super) fn finish(self, recorded_samples: usize) -> StreamFinalizeReply {
        match self.decoder {
            LiveDecoder::Stream(stream, setup) => Ok(stream
                .finish(self.captured_samples, recorded_samples)?
                .map(|(text, model_detected_language)| RunOutcome {
                    setup: *setup,
                    text,
                    model_detected_language,
                })),
            LiveDecoder::Chunked(chunks) => finish_chunks(*chunks, recorded_samples),
        }
    }
}

/// Accumulates small frames while the engine is processing another feed.
/// A successful feed can release pending audio even when capture is silent.
/// Full batches continue through on a slow engine so backlog stays bounded
/// here and the supervisor still receives work if a feed fails silently.
#[derive(Default)]
struct FeedBacklog {
    pending: Vec<f32>,
    awaiting: usize,
    peak_awaiting: usize,
}

impl FeedBacklog {
    fn push(&mut self, pcm: Vec<f32>) -> Option<Vec<f32>> {
        if self.pending.is_empty() {
            self.pending = pcm;
        } else {
            self.pending.extend(pcm);
        }
        if self.awaiting == 0 || self.pending.len() >= MAX_FEED_SAMPLES {
            return self.flush();
        }
        None
    }

    fn acknowledge(&mut self) -> Option<Vec<f32>> {
        self.awaiting -= 1;
        if self.awaiting == 0 {
            return self.flush();
        }
        None
    }

    fn flush(&mut self) -> Option<Vec<f32>> {
        if self.pending.is_empty() {
            return None;
        }
        self.awaiting += 1;
        self.peak_awaiting = self.peak_awaiting.max(self.awaiting);
        Some(std::mem::take(&mut self.pending))
    }
}

#[derive(Default)]
struct EngineFeed {
    stream: Option<StreamHandle>,
    backlog: FeedBacklog,
}

impl EngineFeed {
    fn send(&self, pcm: Option<Vec<f32>>, perf: &Mutex<StreamPerf>) {
        if let (Some(stream), Some(pcm)) = (&self.stream, pcm) {
            lock_perf(perf).record_feed(pcm.len());
            stream.feed(pcm);
        }
    }
}

fn finish_chunks(
    chunks: ChunkedDecode<'_>,
    recorded_samples: usize,
) -> Result<Option<RunOutcome>, EngineError> {
    // A failure stops the decode short of the recording; report the failure.
    if chunks.samples() != recorded_samples && !chunks.failed() {
        debug!(
            "Live chunks saw {} of the recording's {} samples; transcribing it in batch",
            chunks.samples(),
            recorded_samples
        );
        return Ok(None);
    }
    let before_finalize = chunks.decoded();
    match chunks.finish() {
        Ok((transcripts, setup)) => {
            if before_finalize > 0 {
                info!(
                    "{} of {} chunks were decoded before finalize",
                    before_finalize,
                    transcripts.len()
                );
            }
            let (text, model_detected_language) = join_chunks(transcripts);
            Ok(Some(RunOutcome {
                setup,
                text,
                model_detected_language,
            }))
        }
        Err(EngineError::Cancelled) => Err(EngineError::Cancelled),
        Err(e) => {
            info!("Live chunks failed ({}); transcribing in batch", e);
            Ok(None)
        }
    }
}

/// A stream the model decodes as audio arrives, with preview text emitted
/// to the overlay.
struct StreamSession<'a> {
    tm: &'a TranscriptionManager,
    model_id: String,
    feed: Arc<Mutex<EngineFeed>>,
    perf: Arc<Mutex<StreamPerf>>,
    /// In auto mode the model's own LID is the best remaining evidence; the
    /// snapshot is only materialized when it can change the outcome.
    want_language: bool,
}

impl<'a> StreamSession<'a> {
    fn begin(
        tm: &'a TranscriptionManager,
        info: &LoadedInfo,
        settings: &AppSettings,
        setup: &RunSetup,
        model_id: &str,
    ) -> Option<Self> {
        let output_language = setup.output_language(settings, None);

        // Feed results arrive on the engine's thread. They release buffered
        // audio and update preview text.
        let perf = Arc::new(Mutex::new(StreamPerf::new()));
        let feed = Arc::new(Mutex::new(EngineFeed::default()));
        let on_progress = {
            let feed = Arc::downgrade(&feed);
            let perf = Arc::clone(&perf);
            let app_handle = tm.app_handle.clone();
            let preview_script = PreviewScript::new(settings.chinese_script, &output_language);
            move |progress: StreamProgress| {
                if let Some(feed) = feed.upgrade() {
                    let mut feed = feed.lock().unwrap_or_else(|e| e.into_inner());
                    // Finalize takes the handle after explicitly sending the
                    // last pending batch. No callback can queue audio after it.
                    let pcm = feed.backlog.acknowledge();
                    feed.send(pcm, &perf);
                }
                let mut perf = lock_perf(&perf);
                perf.record_compute(progress.elapsed);
                perf.record_update(&progress.update);
                if let Some(text) = progress.text {
                    perf.record_emit();
                    let (committed, tentative) =
                        preview_script.convert(&text.committed, &text.tentative);
                    emit_stream_text(&app_handle, &committed, &tentative);
                }
                perf.maybe_log();
            }
        };

        // Run the stream in the engine's worker process. Feeds are queued
        // without waiting; a crashed or hung worker makes finalize report no
        // result, and the caller falls back to batch transcription.
        // StreamOptions::default() uses CommitPolicy::Auto and lets the
        // family pick its own streaming strategy (no family-specific ext).
        let stream = match tm.engine.start_stream(
            setup.run_options.clone(),
            StreamOptions::default(),
            on_progress,
        ) {
            Ok(stream) => stream,
            Err(e) => {
                error!("Failed to begin stream: {}", e);
                tm.forget_model_if_engine_dropped(model_id, &e.to_string());
                return None;
            }
        };

        feed.lock().unwrap_or_else(|e| e.into_inner()).stream = Some(stream);
        tm.stream_active.store(true, Ordering::Release);
        info!(
            "Live streaming transcription started (model '{}', backend '{}')",
            model_id, info.backend
        );
        Some(Self {
            tm,
            model_id: model_id.to_string(),
            feed,
            perf,
            want_language: matches!(output_language, OutputLanguageEvidence::Unknown),
        })
    }

    fn feed(&mut self, pcm: Vec<f32>) {
        let mut feed = self.feed.lock().unwrap_or_else(|e| e.into_inner());
        let pcm = feed.backlog.push(pcm);
        feed.send(pcm, &self.perf);
    }

    fn finish(
        self,
        captured_samples: usize,
        recorded_samples: usize,
    ) -> Result<Option<Decoded>, EngineError> {
        let (stream, pending_samples, outstanding, peak_outstanding) = {
            let mut feed = self.feed.lock().unwrap_or_else(|e| e.into_inner());
            let pending_samples = feed.backlog.pending.len();
            let pcm = feed.backlog.flush();
            feed.send(pcm, &self.perf);
            (
                feed.stream.take().expect("started stream has a handle"),
                pending_samples,
                feed.backlog.awaiting,
                feed.backlog.peak_awaiting,
            )
        };
        let result = match stream.finalize(self.want_language) {
            // After finalize the committed prefix holds the full text;
            // display() = committed + tentative is the safe read.
            Ok(Some(finalized)) => {
                {
                    let mut perf = lock_perf(&self.perf);
                    perf.record_compute(finalized.elapsed);
                    perf.record_update(&finalized.update);
                }
                // The engine calls progress once per successful feed before
                // processing finalize. A rejected feed can still yield text.
                let unacknowledged = self
                    .feed
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .backlog
                    .awaiting;
                if captured_samples != recorded_samples || unacknowledged != 0 {
                    info!(
                        "Live transcription incomplete: {captured_samples}/{recorded_samples} samples, \
                         {unacknowledged} unacknowledged feeds; transcribing in batch"
                    );
                    Ok(None)
                } else if finalized.text.full.trim().is_empty() {
                    // A stream can miss what a run over the whole recording
                    // finds, so empty text retries in batch.
                    info!("Live transcription produced no text; retrying in batch");
                    Ok(None)
                } else {
                    Ok(Some((finalized.text.full, finalized.language)))
                }
            }
            Ok(None) => {
                error!(
                    "Live transcription could not be finalized; \
                     falling back to batch transcription"
                );
                self.tm.forget_model_if_engine_dropped(
                    &self.model_id,
                    "live transcription failed and the model could not be restarted",
                );
                Ok(None)
            }
            Err(e) => {
                info!("Live transcription finalize stopped: {}", e);
                Err(e)
            }
        };
        let chars = match &result {
            Ok(Some((text, _))) => text.len(),
            _ => 0,
        };
        debug!(
            "Live engine queue at finalize: {pending_samples} buffered samples flushed, \
             {outstanding} feeds outstanding (peak {peak_outstanding})"
        );
        lock_perf(&self.perf).log_finalized(chars);
        result
    }
}

impl Drop for StreamSession<'_> {
    fn drop(&mut self) {
        // Close the handle even if a progress callback just upgraded its
        // weak reference. Dropping the handle skips queued engine feeds.
        let stream = self
            .feed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stream
            .take();
        drop(stream);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_audio_follows_first_feed_after_acknowledgement() {
        let mut backlog = FeedBacklog::default();
        assert_eq!(backlog.push(vec![1.0]), Some(vec![1.0]));
        assert_eq!(backlog.push(vec![2.0]), None);
        assert_eq!(backlog.push(vec![3.0, 4.0]), None);
        assert_eq!(backlog.acknowledge(), Some(vec![2.0, 3.0, 4.0]));
        assert_eq!(backlog.acknowledge(), None);
    }

    #[test]
    fn full_batches_advance_a_slow_engine_and_finalize_flushes_once() {
        let mut backlog = FeedBacklog::default();
        assert_eq!(backlog.push(vec![1.0]), Some(vec![1.0]));
        assert_eq!(backlog.push(vec![2.0; MAX_FEED_SAMPLES / 2]), None);
        let mut expected = vec![2.0; MAX_FEED_SAMPLES / 2];
        expected.extend(vec![3.0; MAX_FEED_SAMPLES / 2]);
        assert_eq!(
            backlog.push(vec![3.0; MAX_FEED_SAMPLES / 2]),
            Some(expected)
        );
        assert_eq!(backlog.push(vec![4.0]), None);
        assert_eq!(backlog.acknowledge(), None);
        assert_eq!(backlog.flush(), Some(vec![4.0]));
        assert_eq!(backlog.flush(), None);
        assert_eq!(backlog.acknowledge(), None);
        assert_eq!(backlog.awaiting, 1);
    }
}
