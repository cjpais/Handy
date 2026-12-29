//! A recording's live decode: a stream the model decodes as audio arrives,
//! a rolling live preview on a non-streaming model, or long-form chunks
//! decoded as the recording goes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use log::{debug, error, info};
use transcribe_cpp::StreamOptions;

use super::chunked::{ChunkSetup, ChunkedDecode, DecodedChunks, PendingSetup};
use super::live_translate::{LiveTranslator, SpeculativeContext, SpeculativeRewriter};
use super::policy::LiveDecode;
use super::{
    emit_stream_text, is_effectively_silent, join_chunks, lock_perf, PreviewScript, RunOutcome,
    RunSetup, StreamFinalizeReply, StreamPerf, TranscriptionManager, MAX_FEED_SAMPLES,
};
use crate::audio_toolkit::constants::WHISPER_SAMPLE_RATE;
use crate::audio_toolkit::OutputLanguageEvidence;
use crate::engine_supervisor::{CancelMark, EngineError, LoadedInfo, StreamHandle, StreamProgress};
use crate::language_detection::Plan;
use crate::settings::AppSettings;

const SAMPLE_RATE: usize = WHISPER_SAMPLE_RATE as usize;
const PREVIEW_WINDOW_SAMPLES: usize = 15 * SAMPLE_RATE;
const PREVIEW_KEEP_OVERLAP_MS: usize = 3_000;
const PREVIEW_KEEP_OVERLAP_SAMPLES: usize = PREVIEW_KEEP_OVERLAP_MS * SAMPLE_RATE / 1000;
const PREVIEW_MIN_TOTAL_SAMPLES: usize = 8_000;
const PREVIEW_MIN_NEW_SAMPLES: usize = 8_000;
const PREVIEW_LANG_DETECT_SPEECH_SAMPLES: usize = 2 * SAMPLE_RATE;
const PREVIEW_GPU_MIN_COOLDOWN: Duration = Duration::from_millis(350);
const PREVIEW_CPU_MIN_COOLDOWN: Duration = Duration::from_millis(800);
const PREVIEW_SLOW_THRESHOLD: Duration = Duration::from_millis(2_500);
/// A preview decode of the whole window can be reused on release when the
/// audio recorded after it is empty or at most this long and the silence gate
/// would also discard it.
const PREVIEW_REUSE_MAX_TAIL_SAMPLES: usize = SAMPLE_RATE / 4;

/// Whether audio recorded after a preview decode is short enough and silent
/// enough under the recording silence gate to reuse that decode instead of
/// running a second full batch decode. Reusing only audio the gate itself
/// discards guarantees quiet speech (e.g. a 0.013 whisper peak) never skips
/// batch decode.
fn preview_tail_reusable(tail: &[f32]) -> bool {
    if tail.is_empty() {
        return true;
    }
    if tail.len() > PREVIEW_REUSE_MAX_TAIL_SAMPLES {
        return false;
    }
    is_effectively_silent(tail)
}

/// One recording's live decode.
pub(super) struct LiveSession<'a> {
    decoder: LiveDecoder<'a>,
    captured_samples: usize,
}

enum LiveDecoder<'a> {
    /// With the run setup its result finishes with.
    Stream(StreamSession<'a>, Box<RunSetup>),
    /// Rolling preview for non-streaming models; always falls back to full-context
    /// batch decode on finalize.
    Preview(Box<PreviewSession<'a>>),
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
        settings: AppSettings,
        speculative: Option<SpeculativeContext>,
    ) -> Option<Self> {
        if mode == LiveDecode::None {
            return None;
        }
        // The same run setup as the batch path: task + language gated
        // against what the model actually advertises.
        let plan = tm.language_plan(&settings, model_id, info);
        let decoder = match mode {
            LiveDecode::None => unreachable!("returned above"),
            LiveDecode::Stream => {
                // A stream's language is fixed before any audio, so it can't
                // be detected; a detect plan falls back.
                let setup = tm.setup_for(info, &settings, &plan, &[]);
                let stream =
                    StreamSession::begin(tm, info, &settings, &setup, model_id, speculative)?;
                LiveDecoder::Stream(stream, Box::new(setup))
            }
            LiveDecode::Preview => {
                let preview =
                    PreviewSession::begin(tm, info, settings, plan, model_id, speculative);
                LiveDecoder::Preview(Box::new(preview))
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

    pub(super) fn is_preview(&self) -> bool {
        matches!(self.decoder, LiveDecoder::Preview(_))
    }

    pub(super) fn feed(&mut self, pcm: Vec<f32>) {
        self.captured_samples += pcm.len();
        match &mut self.decoder {
            LiveDecoder::Stream(stream, _) => stream.feed(pcm),
            LiveDecoder::Preview(preview) => preview.feed(pcm),
            LiveDecoder::Chunked(chunks) => chunks.push(pcm),
        }
    }

    pub(super) fn maybe_preview(&mut self, stopping: &AtomicBool, cancelled: &AtomicBool) {
        if let LiveDecoder::Preview(preview) = &mut self.decoder {
            preview.maybe_preview(stopping, cancelled);
        }
    }

    /// The live result; `None` to transcribe the recording in batch instead.
    /// `recorded_samples` is the whole recording's PCM, used to check coverage
    /// and whether a late tail is silent enough to reuse the last preview.
    pub(super) fn finish(self, recorded_samples: &[f32]) -> StreamFinalizeReply {
        match self.decoder {
            LiveDecoder::Stream(stream, setup) => Ok(stream
                .finish(self.captured_samples, recorded_samples.len())?
                .map(|(text, model_detected_language)| RunOutcome {
                    setup: *setup,
                    text,
                    model_detected_language,
                    timed_segments: None,
                })),
            LiveDecoder::Preview(preview) => preview.finish(recorded_samples),
            LiveDecoder::Chunked(chunks) => finish_chunks(*chunks, recorded_samples.len()),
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
        Ok(DecodedChunks {
            transcripts,
            setup,
            timed_segments,
        }) => {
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
                timed_segments,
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
    translator: Option<Arc<LiveTranslator>>,
    speculative: Option<Arc<SpeculativeRewriter>>,
    finished: bool,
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
        speculative_ctx: Option<SpeculativeContext>,
    ) -> Option<Self> {
        let output_language = setup.output_language(settings, None);

        // Feed results arrive on the engine's thread. They release buffered
        // audio and update preview text.
        let perf = Arc::new(Mutex::new(StreamPerf::new()));
        let feed = Arc::new(Mutex::new(EngineFeed::default()));
        let translator =
            LiveTranslator::from_settings(tm.app_handle.clone(), settings).map(Arc::new);
        let speculative = speculative_ctx.map(|ctx| {
            let norm_settings = settings.clone();
            let norm_lang = output_language.clone();
            let supported_languages = info.capabilities.languages.clone();
            let custom_words_prompted = setup.custom_words_prompted();
            let normalize = Arc::new(move |raw: String| {
                super::post_process_transcription_text(
                    raw,
                    &norm_settings,
                    custom_words_prompted,
                    &norm_lang,
                    &supported_languages,
                )
            });
            Arc::new(SpeculativeRewriter::start(
                tm.app_handle.clone(),
                ctx,
                normalize,
            ))
        });
        let on_progress = {
            let feed = Arc::downgrade(&feed);
            let perf = Arc::clone(&perf);
            let app_handle = tm.app_handle.clone();
            let translator = translator.clone();
            let speculative = speculative.clone();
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
                    if let Some(translator) = &translator {
                        translator.update(&committed, &tentative);
                    }
                    if let Some(speculative) = &speculative {
                        speculative.update(&committed, &tentative);
                    }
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
            translator,
            speculative,
            finished: false,
            want_language: matches!(output_language, OutputLanguageEvidence::Unknown),
        })
    }

    fn feed(&mut self, pcm: Vec<f32>) {
        let mut feed = self.feed.lock().unwrap_or_else(|e| e.into_inner());
        let pcm = feed.backlog.push(pcm);
        feed.send(pcm, &self.perf);
    }

    fn finish(
        mut self,
        captured_samples: usize,
        recorded_samples: usize,
    ) -> Result<Option<Decoded>, EngineError> {
        self.finished = true;
        if let Some(translator) = &self.translator {
            translator.stop();
        }
        if let Some(speculative) = &self.speculative {
            speculative.stop_scheduling();
        }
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
        if let Some(translator) = &self.translator {
            translator.stop();
        }
        if !self.finished {
            if let Some(speculative) = &self.speculative {
                speculative.cancel();
            }
        }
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

fn normalize_word(word: &str) -> String {
    let trimmed = word.trim_matches(|c: char| !c.is_alphanumeric());
    if trimmed.is_empty() {
        word.to_lowercase()
    } else {
        trimmed.to_lowercase()
    }
}

fn words_match(a: &str, b: &str) -> bool {
    normalize_word(a) == normalize_word(b)
}

/// Remove words at the start of a newly rolled window that overlap the tail of
/// `frozen_prefix` (from the 3 s overlap audio).
fn strip_frozen_overlap(frozen_prefix: &str, raw_words: Vec<String>) -> Vec<String> {
    if frozen_prefix.is_empty() || raw_words.is_empty() {
        return raw_words;
    }
    let frozen_words: Vec<&str> = frozen_prefix.split_whitespace().collect();
    if frozen_words.is_empty() {
        return raw_words;
    }
    let tail = &frozen_words[frozen_words.len().saturating_sub(24)..];

    // Exact prefix match (skip = 0), longest overlap first.
    let max_k = tail.len().min(raw_words.len());
    for k in (1..=max_k).rev() {
        let tail_slice = &tail[tail.len() - k..];
        if tail_slice
            .iter()
            .zip(raw_words[..k].iter())
            .all(|(a, b)| words_match(a, b))
        {
            return raw_words[k..].to_vec();
        }
    }

    // If the window cut split the first overlap word, tolerate up to 2 leading
    // garbled words when at least 2 consecutive tail words match.
    let max_skip = 2.min(raw_words.len());
    for skip in 1..=max_skip {
        let max_k = tail.len().min(raw_words.len() - skip);
        for k in (2..=max_k).rev() {
            let tail_slice = &tail[tail.len() - k..];
            if tail_slice
                .iter()
                .zip(raw_words[skip..skip + k].iter())
                .all(|(a, b)| words_match(a, b))
            {
                return raw_words[skip + k..].to_vec();
            }
        }
    }

    raw_words
}

/// Pure word-level LocalAgreement-2 stabilizer for rolling live previews.
/// Committed text is strictly append-only across decodes and window slides.
#[derive(Default, Debug)]
struct PreviewStabilizer {
    frozen_prefix: String,
    prev_window_words: Vec<String>,
    committed_window_words: Vec<String>,
}

impl PreviewStabilizer {
    /// Freeze the current window's committed words into `frozen_prefix` when
    /// the rolling audio buffer slides forward.
    fn freeze_window(&mut self) {
        if !self.committed_window_words.is_empty() {
            if !self.frozen_prefix.is_empty() {
                self.frozen_prefix.push(' ');
            }
            self.frozen_prefix
                .push_str(&self.committed_window_words.join(" "));
        }
        self.committed_window_words.clear();
        self.prev_window_words.clear();
    }

    /// Incorporate the latest window decode and return `(committed, tentative)`.
    fn update(&mut self, window_text: &str) -> (String, String) {
        let raw_words: Vec<String> = window_text.split_whitespace().map(str::to_string).collect();
        let words = strip_frozen_overlap(&self.frozen_prefix, raw_words);

        let lcp = self
            .prev_window_words
            .iter()
            .zip(words.iter())
            .take_while(|(a, b)| words_match(a, b))
            .count();
        let stable_len = lcp.saturating_sub(1);
        if stable_len > self.committed_window_words.len() {
            self.committed_window_words
                .extend_from_slice(&words[self.committed_window_words.len()..stable_len]);
        }
        self.prev_window_words = words;

        let committed = if self.frozen_prefix.is_empty() {
            self.committed_window_words.join(" ")
        } else if self.committed_window_words.is_empty() {
            self.frozen_prefix.clone()
        } else {
            format!(
                "{} {}",
                self.frozen_prefix,
                self.committed_window_words.join(" ")
            )
        };
        let tentative_start = self
            .committed_window_words
            .len()
            .min(self.prev_window_words.len());
        let tentative = self.prev_window_words[tentative_start..].join(" ");
        (committed, tentative)
    }
}

/// Event-driven scheduler and circuit breaker for rolling live previews.
#[derive(Debug)]
struct PreviewScheduler {
    on_gpu: bool,
    last_preview_at: Option<Instant>,
    last_preview_total_samples: usize,
    last_compute: Duration,
    consecutive_slow: u32,
    tripped: bool,
}

impl PreviewScheduler {
    fn new(on_gpu: bool) -> Self {
        Self {
            on_gpu,
            last_preview_at: None,
            last_preview_total_samples: 0,
            last_compute: Duration::ZERO,
            consecutive_slow: 0,
            tripped: false,
        }
    }

    fn cooldown(&self) -> Duration {
        if self.on_gpu {
            PREVIEW_GPU_MIN_COOLDOWN.max(self.last_compute.saturating_mul(2))
        } else {
            PREVIEW_CPU_MIN_COOLDOWN.max(self.last_compute.saturating_mul(3))
        }
    }

    fn should_run(
        &self,
        total_samples: usize,
        now: Instant,
        stopping: bool,
        cancelled: bool,
    ) -> bool {
        if stopping || cancelled || self.tripped {
            return false;
        }
        if total_samples < PREVIEW_MIN_TOTAL_SAMPLES {
            return false;
        }
        if total_samples.saturating_sub(self.last_preview_total_samples) < PREVIEW_MIN_NEW_SAMPLES {
            return false;
        }
        if let Some(last_at) = self.last_preview_at {
            if now.saturating_duration_since(last_at) < self.cooldown() {
                return false;
            }
        }
        true
    }

    fn record_result(&mut self, total_samples: usize, finished_at: Instant, compute: Duration) {
        self.last_preview_total_samples = total_samples;
        self.last_preview_at = Some(finished_at);
        self.last_compute = compute;
        if compute > PREVIEW_SLOW_THRESHOLD {
            self.consecutive_slow += 1;
            let limit = if self.on_gpu { 2 } else { 1 };
            if self.consecutive_slow >= limit {
                self.tripped = true;
            }
        } else {
            self.consecutive_slow = 0;
        }
    }

    fn is_tripped(&self) -> bool {
        self.tripped
    }
}

/// Rolling live preview for non-streaming models. Emits stabilized preview text
/// to the overlay while recording, and always returns `Ok(None)` on finish so
/// `transcribe_recording()` falls back to full-context `decode_batch()`.
struct PreviewSession<'a> {
    tm: &'a TranscriptionManager,
    mark: CancelMark,
    model_id: String,
    info: LoadedInfo,
    settings: AppSettings,
    plan: Plan,
    setup: Option<RunSetup>,
    language_detected: bool,
    window_pcm: Vec<f32>,
    total_samples: usize,
    scheduler: PreviewScheduler,
    stabilizer: PreviewStabilizer,
    last_emitted: (String, String),
    translator: Option<LiveTranslator>,
    speculative: Option<SpeculativeRewriter>,
    /// Samples covered by the last successful whole-window preview decode.
    last_preview_samples: usize,
    /// The last successful whole-window preview decode, reusable on release.
    last_preview_outcome: Option<RunOutcome>,
    finished: bool,
    failed: bool,
}

impl<'a> PreviewSession<'a> {
    fn begin(
        tm: &'a TranscriptionManager,
        info: &LoadedInfo,
        settings: AppSettings,
        plan: Plan,
        model_id: &str,
        speculative_ctx: Option<SpeculativeContext>,
    ) -> Self {
        tm.stream_active.store(true, Ordering::Release);
        info!(
            "Live rolling preview started (model '{}', backend '{}', on_gpu={})",
            model_id, info.backend, info.on_gpu
        );
        let translator = LiveTranslator::from_settings(tm.app_handle.clone(), &settings);
        let speculative = speculative_ctx.map(|ctx| {
            let norm_settings = settings.clone();
            let supported_languages = info.capabilities.languages.clone();
            let normalize = Arc::new(move |raw: String| {
                super::post_process_transcription_text(
                    raw,
                    &norm_settings,
                    false,
                    &OutputLanguageEvidence::Unknown,
                    &supported_languages,
                )
            });
            SpeculativeRewriter::start(tm.app_handle.clone(), ctx, normalize)
        });
        Self {
            tm,
            mark: tm.engine.cancel_mark(),
            model_id: model_id.to_string(),
            info: info.clone(),
            settings,
            language_detected: !plan.detects(),
            plan,
            setup: None,
            window_pcm: Vec::new(),
            total_samples: 0,
            scheduler: PreviewScheduler::new(info.on_gpu),
            stabilizer: PreviewStabilizer::default(),
            last_emitted: (String::new(), String::new()),
            translator,
            speculative,
            last_preview_samples: 0,
            last_preview_outcome: None,
            finished: false,
            failed: false,
        }
    }

    fn feed(&mut self, pcm: Vec<f32>) {
        self.total_samples += pcm.len();
        if self.failed || self.scheduler.is_tripped() {
            return;
        }
        self.window_pcm.extend(pcm);
        if self.window_pcm.len() > PREVIEW_WINDOW_SAMPLES {
            let drop_len = self.window_pcm.len() - PREVIEW_KEEP_OVERLAP_SAMPLES;
            self.window_pcm.drain(..drop_len);
            self.stabilizer.freeze_window();
        }
    }

    fn resolve_setup(&mut self) {
        if self.language_detected && self.setup.is_some() {
            return;
        }
        if self.plan.detects() && self.tm.model_manager.language_detector_path().is_some() {
            if self.window_pcm.len() >= PREVIEW_LANG_DETECT_SPEECH_SAMPLES {
                let speech = self.tm.detection_speech(&self.settings, &self.window_pcm);
                if speech.len() >= PREVIEW_LANG_DETECT_SPEECH_SAMPLES {
                    let setup = self.tm.setup_for_speech(
                        &self.info,
                        &self.settings,
                        &self.plan,
                        Some(&speech),
                    );
                    self.setup = Some(setup);
                    self.language_detected = true;
                    return;
                }
            }
            if self.setup.is_none() {
                let setup =
                    self.tm
                        .setup_for_speech(&self.info, &self.settings, &self.plan, Some(&[]));
                self.setup = Some(setup);
            }
        } else {
            if self.setup.is_none() {
                let setup = self
                    .tm
                    .setup_for_speech(&self.info, &self.settings, &self.plan, None);
                self.setup = Some(setup);
            }
            self.language_detected = true;
        }
    }

    fn maybe_preview(&mut self, stopping: &AtomicBool, cancelled: &AtomicBool) {
        if self.failed {
            return;
        }
        let now = Instant::now();
        if !self.scheduler.should_run(
            self.total_samples,
            now,
            stopping.load(Ordering::Acquire),
            cancelled.load(Ordering::Acquire),
        ) {
            return;
        }
        if self.window_pcm.is_empty() {
            return;
        }

        self.resolve_setup();

        if stopping.load(Ordering::Acquire) || cancelled.load(Ordering::Acquire) {
            return;
        }

        let run_options = self
            .setup
            .as_ref()
            .expect("setup resolved before preview")
            .run_options
            .clone();
        let started = Instant::now();
        let result = self.tm.run_batch(
            self.mark,
            self.window_pcm.clone().into(),
            &run_options,
            &self.model_id,
        );
        let finished = Instant::now();
        let elapsed = finished.saturating_duration_since(started);

        match result {
            Ok(transcript) => {
                self.scheduler
                    .record_result(self.total_samples, finished, elapsed);
                if !self.scheduler.is_tripped()
                    && !self.plan.detects()
                    && self.total_samples <= PREVIEW_WINDOW_SAMPLES
                    && self.language_detected
                {
                    if let Some(setup) = self.setup.as_ref() {
                        let mut timed_segments = Some(Vec::new());
                        super::job::append_timed_segments(
                            &mut timed_segments,
                            &transcript,
                            0,
                            self.window_pcm.len(),
                        );
                        self.last_preview_samples = self.window_pcm.len();
                        self.last_preview_outcome = Some(RunOutcome {
                            setup: setup.clone(),
                            text: transcript.text.clone(),
                            model_detected_language: transcript.language.clone(),
                            timed_segments: timed_segments.filter(|segments| !segments.is_empty()),
                        });
                    }
                }
                if self.scheduler.is_tripped() {
                    info!(
                        "Live preview circuit breaker tripped after {:.2}s compute on {} \
                         ({} samples); disabling preview for this recording",
                        elapsed.as_secs_f64(),
                        if self.info.on_gpu { "GPU" } else { "CPU" },
                        self.window_pcm.len()
                    );
                    self.window_pcm.clear();
                    self.window_pcm.shrink_to_fit();
                }
                if stopping.load(Ordering::Acquire) || cancelled.load(Ordering::Acquire) {
                    return;
                }
                let (raw_committed, raw_tentative) = self.stabilizer.update(&transcript.text);
                if raw_committed.is_empty() && raw_tentative.is_empty() {
                    return;
                }
                let output_language = self
                    .setup
                    .as_ref()
                    .expect("setup resolved before preview")
                    .output_language(&self.settings, transcript.language);
                let preview_script =
                    PreviewScript::new(self.settings.chinese_script, &output_language);
                let (committed, tentative) = preview_script.convert(&raw_committed, &raw_tentative);
                if committed != self.last_emitted.0 || tentative != self.last_emitted.1 {
                    emit_stream_text(&self.tm.app_handle, &committed, &tentative);
                    if let Some(translator) = &self.translator {
                        translator.update(&committed, &tentative);
                    }
                    if let Some(speculative) = &self.speculative {
                        speculative.update(&committed, &tentative);
                    }
                    self.last_emitted = (committed, tentative);
                }
            }
            Err(EngineError::Cancelled) => {
                debug!("Live preview stopped by cancel");
                self.failed = true;
                self.window_pcm.clear();
            }
            Err(e) => {
                info!(
                    "Live preview failed ({}); disabling preview for this recording",
                    e
                );
                self.failed = true;
                self.window_pcm.clear();
            }
        }
    }

    fn finish(mut self, recorded_samples: &[f32]) -> StreamFinalizeReply {
        self.finished = true;
        if let Some(translator) = &self.translator {
            translator.stop();
        }
        if let Some(speculative) = &self.speculative {
            speculative.stop_scheduling();
        }
        let recorded_len = recorded_samples.len();
        if !self.failed
            && !self.plan.detects()
            && recorded_len >= self.last_preview_samples
            && recorded_len <= PREVIEW_WINDOW_SAMPLES
        {
            if let Some(outcome) = self.last_preview_outcome.take() {
                let tail = &recorded_samples[self.last_preview_samples..];
                if preview_tail_reusable(tail) {
                    debug!(
                        "Reusing whole-window preview decode ({} samples, {} tail samples)",
                        recorded_len,
                        tail.len()
                    );
                    return Ok(Some(outcome));
                }
            }
        }
        Ok(None)
    }
}

impl Drop for PreviewSession<'_> {
    fn drop(&mut self) {
        if !self.finished {
            if let Some(speculative) = &self.speculative {
                speculative.cancel();
            }
        }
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

    #[test]
    fn stabilizer_commits_lcp_minus_one_across_updates() {
        let mut stabilizer = PreviewStabilizer::default();
        assert_eq!(
            stabilizer.update("one two three"),
            ("".to_string(), "one two three".to_string())
        );
        assert_eq!(
            stabilizer.update("one two three four"),
            ("one two".to_string(), "three four".to_string())
        );
        assert_eq!(
            stabilizer.update("one two three four five"),
            ("one two three".to_string(), "four five".to_string())
        );
    }

    #[test]
    fn stabilizer_matches_words_across_case_and_punctuation() {
        let mut stabilizer = PreviewStabilizer::default();
        assert_eq!(
            stabilizer.update("Привет как дела"),
            ("".to_string(), "Привет как дела".to_string())
        );
        assert_eq!(
            stabilizer.update("Привет, как дела сегодня"),
            ("Привет, как".to_string(), "дела сегодня".to_string())
        );
    }

    #[test]
    fn stabilizer_never_shrinks_committed_on_divergence_or_empty() {
        let mut stabilizer = PreviewStabilizer::default();
        stabilizer.update("one two three");
        assert_eq!(
            stabilizer.update("one two three four"),
            ("one two".to_string(), "three four".to_string())
        );
        assert_eq!(
            stabilizer.update("one"),
            ("one two".to_string(), "".to_string())
        );
        assert_eq!(
            stabilizer.update(""),
            ("one two".to_string(), "".to_string())
        );
    }

    #[test]
    fn stabilizer_freezes_prefix_and_deduplicates_window_overlap() {
        let mut stabilizer = PreviewStabilizer::default();
        stabilizer.update("one two three four");
        assert_eq!(
            stabilizer.update("one two three four five"),
            ("one two three".to_string(), "four five".to_string())
        );

        stabilizer.freeze_window();
        assert_eq!(stabilizer.frozen_prefix, "one two three");

        // Exact overlap suffix stripped
        assert_eq!(
            stabilizer.update("two three four five six"),
            ("one two three".to_string(), "four five six".to_string())
        );
        assert_eq!(
            stabilizer.update("two three four five six seven"),
            (
                "one two three four five".to_string(),
                "six seven".to_string()
            )
        );
    }

    #[test]
    fn stabilizer_handles_garbled_cut_word_and_pure_overlap() {
        let mut stabilizer = PreviewStabilizer::default();
        stabilizer.update("alpha beta gamma delta");
        stabilizer.update("alpha beta gamma delta epsilon");
        stabilizer.freeze_window();
        assert_eq!(stabilizer.frozen_prefix, "alpha beta gamma");

        // Cut split "alpha" -> garbled token followed by 2 matching tail words
        assert_eq!(
            stabilizer.update("garbled beta gamma delta"),
            ("alpha beta gamma".to_string(), "delta".to_string())
        );
        // Pure overlap yields empty tentative
        assert_eq!(
            stabilizer.update("beta gamma"),
            ("alpha beta gamma".to_string(), "".to_string())
        );
        // Single common word after skip > 0 is NOT falsely stripped
        assert_eq!(
            stabilizer.update("fresh gamma next"),
            (
                "alpha beta gamma".to_string(),
                "fresh gamma next".to_string()
            )
        );
    }

    #[test]
    fn scheduler_enforces_sample_thresholds_and_stop_cancel_flags() {
        let t0 = Instant::now();
        let mut scheduler = PreviewScheduler::new(true);

        assert!(!scheduler.should_run(7_999, t0, false, false));
        assert!(!scheduler.should_run(8_000, t0, true, false));
        assert!(!scheduler.should_run(8_000, t0, false, true));
        assert!(scheduler.should_run(8_000, t0, false, false));

        scheduler.record_result(8_000, t0, Duration::from_millis(100));
        let later = t0 + Duration::from_secs(2);
        assert!(!scheduler.should_run(15_999, later, false, false));
        assert!(scheduler.should_run(16_000, later, false, false));
    }

    #[test]
    fn scheduler_applies_adaptive_gpu_and_cpu_cooldowns() {
        let t0 = Instant::now();

        let mut gpu = PreviewScheduler::new(true);
        gpu.record_result(8_000, t0, Duration::from_millis(100));
        assert_eq!(gpu.cooldown(), Duration::from_millis(350));
        assert!(!gpu.should_run(16_000, t0 + Duration::from_millis(349), false, false));
        assert!(gpu.should_run(16_000, t0 + Duration::from_millis(350), false, false));

        gpu.record_result(16_000, t0, Duration::from_millis(400));
        assert_eq!(gpu.cooldown(), Duration::from_millis(800));
        assert!(!gpu.should_run(24_000, t0 + Duration::from_millis(799), false, false));
        assert!(gpu.should_run(24_000, t0 + Duration::from_millis(800), false, false));

        let mut cpu = PreviewScheduler::new(false);
        cpu.record_result(8_000, t0, Duration::from_millis(100));
        assert_eq!(cpu.cooldown(), Duration::from_millis(800));
        assert!(!cpu.should_run(16_000, t0 + Duration::from_millis(799), false, false));
        assert!(cpu.should_run(16_000, t0 + Duration::from_millis(800), false, false));

        cpu.record_result(16_000, t0, Duration::from_millis(400));
        assert_eq!(cpu.cooldown(), Duration::from_millis(1_200));
        assert!(!cpu.should_run(24_000, t0 + Duration::from_millis(1_199), false, false));
        assert!(cpu.should_run(24_000, t0 + Duration::from_millis(1_200), false, false));
    }

    #[test]
    fn scheduler_circuit_breaker_trips_1x_cpu_and_2x_consecutive_gpu() {
        let t0 = Instant::now();
        let far = t0 + Duration::from_secs(30);

        let mut cpu = PreviewScheduler::new(false);
        cpu.record_result(8_000, t0, Duration::from_millis(2_500));
        assert!(!cpu.is_tripped());
        assert!(cpu.should_run(16_000, far, false, false));

        cpu.record_result(16_000, t0, Duration::from_millis(2_501));
        assert!(cpu.is_tripped());
        assert!(!cpu.should_run(24_000, far, false, false));

        let mut gpu = PreviewScheduler::new(true);
        gpu.record_result(8_000, t0, Duration::from_millis(2_600));
        assert!(!gpu.is_tripped());
        assert!(gpu.should_run(16_000, far, false, false));

        // A fast decode resets the consecutive slow counter.
        gpu.record_result(16_000, t0, Duration::from_millis(400));
        assert!(!gpu.is_tripped());

        gpu.record_result(24_000, t0, Duration::from_millis(2_600));
        assert!(!gpu.is_tripped());
        gpu.record_result(32_000, t0, Duration::from_millis(2_600));
        assert!(gpu.is_tripped());
        assert!(!gpu.should_run(40_000, far, false, false));
    }

    #[test]
    fn preview_tail_reusable_only_for_short_silent_tail() {
        assert!(preview_tail_reusable(&[]));
        assert!(preview_tail_reusable(&[0.0; 1_000]));
        assert!(preview_tail_reusable(
            &[0.001; PREVIEW_REUSE_MAX_TAIL_SAMPLES]
        ));
        // Sustained quiet audio is preserved by the silence gate, not reused.
        assert!(!preview_tail_reusable(
            &[0.005; PREVIEW_REUSE_MAX_TAIL_SAMPLES]
        ));
        assert!(!preview_tail_reusable(&[0.2; 100]));
        assert!(!preview_tail_reusable(
            &[0.0; PREVIEW_REUSE_MAX_TAIL_SAMPLES + 1]
        ));
        // A single 0.013 whisper peak must not qualify as silent.
        let mut whisper = vec![0.0; 1_000];
        whisper[500] = 0.013;
        assert!(!preview_tail_reusable(&whisper));
        // A low RMS is not enough when a single sample peaks.
        let mut spiky = vec![0.0; 1_000];
        spiky[500] = 0.05;
        assert!(!preview_tail_reusable(&spiky));
    }
}
