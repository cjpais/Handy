//! Background transcription, always chunked: chunks are the unit of
//! progress, of yielding to dictation, and of retry.

use anyhow::Result;
use log::{debug, info, warn};
use std::time::Instant;
use transcribe_cpp::{TimestampKind, Transcript};

use super::{
    agreed_language, create_smoothed_detector, engine_error, post_process_transcription_text,
    real_time_factor, speech_head, BatchBackend, BatchContext, SilenceGate, TimedSegment,
    Transcription, TranscriptionManager, SILENCE_WINDOW,
};
use crate::audio_toolkit::text::{apply_replacement_rules, apply_voice_snippets};
use crate::audio_toolkit::{
    audio::Recording,
    chunking::{MakeScorer, RecordingCuts, MAX_CHUNK_SAMPLES},
    VoiceActivityDetector,
};
use crate::engine_supervisor::EngineError;
use crate::managers::audio::create_detector;

/// Tries per chunk when a dictation's cancel interrupts it.
const MAX_CHUNK_ATTEMPTS: usize = 3;

/// Audio handed to the chunker at a time: the first chunk is transcribed
/// without scoring the whole file first. Cuts match the whole-file plan (a
/// rare short blip at a feed boundary can nudge one within its pause).
const FEED_SAMPLES: usize = 60 * 16_000;

/// What a background transcription asks of whoever runs it.
pub trait ChunkControl {
    /// Called before each feed to the chunker and before each chunk is
    /// decoded. Blocks while dictation is using the engine; `false` stops the
    /// transcription.
    fn proceed(&self) -> bool;
    fn cancellation(&self) -> Option<tokio::sync::watch::Receiver<bool>> {
        None
    }
    /// `done` of `total` samples are transcribed.
    fn progress(&self, done: usize, total: usize);
}

fn silent_recording(audio: &mut Recording, control: &dyn ChunkControl) -> Result<bool> {
    const BLOCK: usize = SILENCE_WINDOW * 128;
    let mut gate = SilenceGate::default();
    let mut block = Vec::new();
    for start in (0..audio.len()).step_by(BLOCK) {
        if !control.proceed() {
            return Ok(false);
        }
        audio.read(start, BLOCK.min(audio.len() - start), &mut block)?;
        if !gate.push(&block) {
            return Ok(false);
        }
    }
    Ok(gate.silent(audio.len()))
}

fn recording_speech(
    audio: &mut Recording,
    vad: &mut dyn VoiceActivityDetector,
    limit: usize,
    control: &dyn ChunkControl,
) -> Result<Vec<f32>> {
    let mut speech = Vec::new();
    let mut block = Vec::new();
    let size = vad.frame_samples() * 128;
    for start in (0..audio.len()).step_by(size) {
        if !control.proceed() {
            return Ok(Vec::new());
        }
        audio.read(start, size.min(audio.len() - start), &mut block)?;
        match speech_head(vad, &block, limit - speech.len()) {
            Ok(head) => speech.extend(head),
            Err(e) => {
                warn!("Language detection: VAD failed: {e:#}");
                return Ok(Vec::new());
            }
        }
        if speech.len() == limit {
            break;
        }
    }
    Ok(speech)
}

fn recording_chunks(
    audio: &mut Recording,
    make: MakeScorer,
    control: &dyn ChunkControl,
    mut emit: impl FnMut(Vec<f32>) -> Result<bool>,
) -> Result<bool> {
    let total = audio.len();
    let mut committed = 0;
    let mut cuts = RecordingCuts::default();
    let mut block = Vec::new();
    // During an open pause, remember only offsets, not PCM. Even the largest
    // history WAV fits fewer than 27k five-second cuts.
    let mut pending = Vec::new();
    let mut scorer: Option<Box<dyn crate::audio_toolkit::SpeechScorer>> = None;
    let mut fed = 0;
    while total - committed > MAX_CHUNK_SAMPLES {
        if !control.proceed() {
            return Ok(false);
        }
        let last = fed == total;
        fed = (fed + FEED_SAMPLES).min(total);
        if !last && !RecordingCuts::needs_feed(fed, committed) {
            continue;
        }
        let vad = match &mut scorer {
            Some(vad) => vad,
            None => match make() {
                Ok(vad) => scorer.insert(vad),
                Err(e) => {
                    warn!("Voice activity detection failed; decoding the rest in one piece: {e:#}");
                    break;
                }
            },
        };
        let frame = vad.frame_samples();
        let first = cuts.scored();
        let whole = (fed - first) / frame * frame;
        let tail = if last { fed - first - whole } else { 0 };
        let mut failed = false;
        for count in [whole, tail].into_iter().filter(|&n| n != 0) {
            audio.read(cuts.scored(), count, &mut block)?;
            block.resize(count.next_multiple_of(frame), 0.0);
            match vad.score(&block) {
                Ok(probs) => cuts.push(&probs, frame),
                Err(e) => {
                    warn!("Voice activity detection failed; decoding the rest in one piece: {e:#}");
                    failed = true;
                    break;
                }
            }
        }
        if failed {
            break;
        }
        let scored = if last { total } else { cuts.scored() };
        pending.extend(cuts.ready(scored, last));
        if last || cuts.can_commit() {
            for end in pending.drain(..) {
                if !control.proceed() {
                    return Ok(false);
                }
                let mut chunk = Vec::new();
                audio.read(committed, end - committed, &mut chunk)?;
                if !emit(chunk)? {
                    return Ok(false);
                }
                committed = end;
            }
        }
        if last {
            break;
        }
    }
    // As with Chunker, VAD failure leaves the entire uncommitted remainder
    // as one chunk. Only that exceptional path can exceed 40 seconds of PCM.
    if !control.proceed() {
        return Ok(false);
    }
    audio.read(committed, total - committed, &mut block)?;
    emit(block)
}

impl TranscriptionManager {
    /// Transcribe `audio` chunk by chunk with the selected model, one
    /// paragraph per chunk. `None` if `control` stopped it.
    pub(crate) fn transcribe_in_chunks(
        &self,
        mut audio: Recording,
        control: &dyn ChunkControl,
    ) -> Result<Option<Transcription>> {
        let started = Instant::now();
        let total = audio.len();
        let settings = crate::settings::get_settings(&self.app_handle);
        if settings.silence_gate_enabled && silent_recording(&mut audio, control)? {
            if total > 0 {
                if !control.proceed() {
                    return Ok(None);
                }
                control.progress(total, total);
            }
            return Ok(Some(Transcription {
                text: String::new(),
                language: None,
                matched_whole_snippet: false,
                voice_command: None,
                timed_segments: None,
            }));
        }

        if !control.proceed() {
            return Ok(None);
        }
        if !settings.uses_http_stt() {
            self.touch_activity();
            self.ensure_selected_model(&settings)?;
        }
        // Build the run options once for the job's selected model.
        let BatchContext {
            settings,
            active_model,
            setup,
            backend,
        } = self.batch_context(&settings, || {
            let mut vad = match create_smoothed_detector(settings.vad_backend, &self.app_handle) {
                Ok(vad) => vad,
                Err(e) => {
                    warn!("Language detection: VAD failed: {e:#}");
                    return Ok(Vec::new());
                }
            };
            recording_speech(
                &mut audio,
                &mut vad,
                settings.language_detection_window_samples(),
                control,
            )
        })?;

        let vad_backend = settings.vad_backend;
        let app_handle = self.app_handle.clone();
        let make: MakeScorer = Box::new(move || create_detector(vad_backend, &app_handle));

        let mut transcripts: Vec<Transcript> = Vec::new();
        let mut done = 0;
        let mut timed_segments = Some(Vec::new());
        control.progress(done, total);
        let complete = recording_chunks(&mut audio, make, control, |chunk| {
            let len = chunk.len();
            let chunk = crate::engine_supervisor::Pcm::from(chunk);
            let mut attempts = 0;
            let transcript = loop {
                if !control.proceed() {
                    return Ok(false);
                }
                if let BatchBackend::Http(client) = &backend {
                    break client.transcribe(
                        &self.app_handle,
                        chunk.samples(),
                        &settings,
                        setup.applied_language_hint.as_deref(),
                        control.cancellation(),
                    )?;
                }
                // A dictation profile can temporarily replace the job's model.
                self.ensure_selected_model(&settings)?;
                if !control.proceed() {
                    return Ok(false);
                }
                attempts += 1;
                // A fresh mark per chunk: a dictation's cancel stops only
                // the chunk it caught, which is then tried again.
                let mark = self.engine.cancel_mark();
                match self.run_batch(mark, chunk.clone(), &setup.run_options, &active_model) {
                    Ok(transcript) => break transcript,
                    Err(EngineError::Cancelled) if attempts < MAX_CHUNK_ATTEMPTS => {
                        warn!("A background chunk was cancelled; trying it again");
                    }
                    Err(e) => return Err(engine_error(e)),
                }
            };
            append_timed_segments(&mut timed_segments, &transcript, done, len);
            transcripts.push(transcript);
            done += len;
            control.progress(done, total);
            Ok(true)
        })?;
        if !complete {
            return Ok(None);
        }

        debug!("Transcribed {} chunks in the background", transcripts.len());
        let language = setup.spoken_language(agreed_language(&transcripts).as_deref());
        let paragraphs: Vec<String> = transcripts
            .into_iter()
            .map(|t| {
                let output_language = setup.output_language(&settings, t.language);
                post_process_transcription_text(
                    t.text,
                    &settings,
                    setup.custom_words_prompted(),
                    &output_language,
                    &setup.languages,
                )
            })
            .filter(|p| !p.trim().is_empty())
            .collect();

        let elapsed_secs = started.elapsed().as_secs_f64();
        let audio_secs = total as f64 / 16_000.0;
        info!(
            "Background transcription of {:.1}s of audio in {} paragraphs took {:.1}s ({:.1}x real time)",
            audio_secs,
            paragraphs.len(),
            elapsed_secs,
            real_time_factor(audio_secs, elapsed_secs)
        );
        let (text, matched_whole_snippet) =
            apply_voice_snippets(&paragraphs.join("\n\n"), &settings.voice_snippets);
        let text = if matched_whole_snippet {
            text
        } else {
            apply_replacement_rules(&text, &settings.replacement_rules)
        };
        Ok(Some(Transcription {
            text,
            language: Some(language),
            matched_whole_snippet,
            voice_command: None,
            timed_segments: timed_segments.filter(|segments| !segments.is_empty()),
        }))
    }
}

// Chunker partitions the entire PCM without dropping pauses or overlapping
// ranges. A missing time in any spoken chunk makes the subtitle track incomplete.
pub(super) fn append_timed_segments(
    track: &mut Option<Vec<TimedSegment>>,
    transcript: &Transcript,
    offset_samples: usize,
    chunk_samples: usize,
) {
    let Some(segments) = track else { return };
    if transcript.text.trim().is_empty() {
        return;
    }
    if matches!(
        transcript.timestamp_kind,
        TimestampKind::None | TimestampKind::Auto
    ) || transcript.segments.is_empty()
    {
        *track = None;
        return;
    }

    const SAMPLES_PER_MS: usize = 16;
    let offset = (offset_samples / SAMPLES_PER_MS) as i64;
    let limit = ((offset_samples + chunk_samples) / SAMPLES_PER_MS) as i64;
    let count = segments.len();
    for segment in &transcript.segments {
        let text = segment.text.trim();
        if text.is_empty() {
            continue;
        }
        let start_ms = offset.saturating_add(segment.t0_ms);
        let end_ms = offset.saturating_add(segment.t1_ms).min(limit);
        if segment.t0_ms < 0 || start_ms >= end_ms {
            *track = None;
            return;
        }
        segments.push(TimedSegment {
            start_ms,
            end_ms,
            text: text.to_owned(),
        });
    }
    if segments.len() == count {
        *track = None;
    } else {
        segments[count..].sort_by_key(|segment| segment.start_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_toolkit::{chunking::Chunker, vad::VadFrame, SpeechScorer};
    use transcribe_cpp::Segment;

    struct Continue;
    impl ChunkControl for Continue {
        fn proceed(&self) -> bool {
            true
        }
        fn progress(&self, _: usize, _: usize) {}
    }

    struct Script {
        fail_after: Option<usize>,
    }

    impl VoiceActivityDetector for Script {
        fn frame_samples(&self) -> usize {
            512
        }
        fn push_frame<'a>(&'a mut self, frame: &'a [f32]) -> Result<VadFrame<'a>> {
            Ok(if frame[0] > 0.5 {
                VadFrame::Speech(frame)
            } else {
                VadFrame::Noise
            })
        }
    }

    impl SpeechScorer for Script {
        fn score(&mut self, frames: &[f32]) -> Result<Vec<f32>> {
            if let Some(left) = &mut self.fail_after {
                anyhow::ensure!(*left > 0, "VAD failed");
                *left -= 1;
            }
            Ok(frames
                .chunks_exact(self.frame_samples())
                .map(|f| f[0])
                .collect())
        }
    }

    fn spool(samples: &[f32]) -> Recording {
        Recording::decode(|emit| {
            for block in samples.chunks(3333) {
                emit(block)?;
            }
            Ok(Some(()))
        })
        .unwrap()
        .unwrap()
    }

    #[test]
    fn disk_chunks_match_live_feeds_with_open_pauses_partial_frames_and_vad_failures() {
        for (len, fail_after) in [
            (MAX_CHUNK_SAMPLES, Some(0)),
            (MAX_CHUNK_SAMPLES + 1, None),
            (FEED_SAMPLES * 4 + 313, None),
            (FEED_SAMPLES * 3 + 317, Some(1)),
            (FEED_SAMPLES * 4, Some(3)),
        ] {
            let pcm: Vec<_> = (0..len)
                .map(|i| {
                    let sec = i / 16_000;
                    if (5..58).contains(&sec) && sec % 13 != 0 || (151..190).contains(&sec) {
                        0.8754321
                    } else {
                        0.0000123
                    }
                })
                .collect();
            let make = || -> MakeScorer { Box::new(move || Ok(Box::new(Script { fail_after }))) };
            let mut old = Chunker::new(make());
            let mut expected = Vec::new();
            for feed in pcm.chunks(FEED_SAMPLES) {
                expected.extend(old.push(feed).into_iter().map(|chunk| chunk.len()));
            }
            expected.extend(old.finish().into_iter().map(|chunk| chunk.len()));
            let mut actual = Vec::new();
            let mut offset = 0;
            assert!(
                recording_chunks(&mut spool(&pcm), make(), &Continue, |chunk| {
                    assert_eq!(chunk, pcm[offset..offset + chunk.len()]);
                    actual.push(chunk.len());
                    offset += chunk.len();
                    Ok(true)
                })
                .unwrap()
            );
            assert_eq!(actual, expected);
            assert_eq!(offset, pcm.len());
        }
    }

    #[test]
    fn disk_gate_and_language_window_match_whole_clip_after_leading_silence() {
        let mut pcm = vec![0.001; 160_123];
        for level in [0.001, 0.003, 0.9, f32::NAN] {
            pcm[131_072..].fill(level);
            let mut audio = spool(&pcm);
            assert_eq!(
                silent_recording(&mut audio, &Continue).unwrap(),
                super::super::is_effectively_silent(&pcm)
            );
            let mut vad = Script { fail_after: None };
            let expected = speech_head(&mut vad, &pcm, 1001).unwrap();
            assert_eq!(
                recording_speech(&mut audio, &mut vad, 1001, &Continue).unwrap(),
                expected
            );
        }
    }

    fn timed_chunk(start: i64, end: i64) -> Transcript {
        Transcript {
            text: "Speech".into(),
            timestamp_kind: TimestampKind::Segment,
            segments: vec![Segment {
                text: " Speech ".into(),
                t0_ms: start,
                t1_ms: end,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn segments_keep_leading_pause_and_chunk_offsets() {
        let mut track = Some(Vec::new());
        append_timed_segments(&mut track, &timed_chunk(800, 1250), 0, 480_000);
        append_timed_segments(&mut track, &Transcript::default(), 480_000, 480_000);
        append_timed_segments(&mut track, &timed_chunk(200, 1200), 960_000, 16_000);
        let track = track.unwrap();
        assert_eq!((track[0].start_ms, track[0].end_ms), (800, 1250));
        assert_eq!((track[1].start_ms, track[1].end_ms), (60_200, 61_000));
    }

    #[test]
    fn partial_or_untimed_speech_has_no_subtitle_track() {
        let mut track = Some(Vec::new());
        append_timed_segments(&mut track, &timed_chunk(0, 100), 0, 480_000);
        append_timed_segments(&mut track, &timed_chunk(0, 0), 480_000, 16_000);
        assert_eq!(track, None);
        let mut track = Some(Vec::new());
        append_timed_segments(
            &mut track,
            &Transcript {
                text: "Speech".into(),
                ..Default::default()
            },
            0,
            16_000,
        );
        assert_eq!(track, None);
    }
}
