//! Background transcription, always chunked: chunks are the unit of
//! progress, of yielding to dictation, and of retry.

use anyhow::Result;
use log::{debug, info, warn};
use std::time::Instant;
use transcribe_cpp::{TimestampKind, Transcript};

use super::{
    agreed_language, engine_error, post_process_transcription_text, real_time_factor,
    should_skip_audio, BatchBackend, BatchContext, TimedSegment, Transcription,
    TranscriptionManager,
};
use crate::audio_toolkit::chunking::Chunker;
use crate::audio_toolkit::text::{apply_replacement_rules, apply_voice_snippets};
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

impl TranscriptionManager {
    /// Transcribe `audio` chunk by chunk with the selected model, one
    /// paragraph per chunk. `None` if `control` stopped it.
    pub fn transcribe_in_chunks(
        &self,
        audio: Vec<f32>,
        control: &dyn ChunkControl,
    ) -> Result<Option<Transcription>> {
        let started = Instant::now();
        let total = audio.len();
        let settings = crate::settings::get_settings(&self.app_handle);
        if should_skip_audio(&audio, &settings) {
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
        } = self.batch_context(&audio, &settings)?;

        let vad_backend = settings.vad_backend;
        let app_handle = self.app_handle.clone();
        let mut chunker = Chunker::new(Box::new(move || create_detector(vad_backend, &app_handle)));
        let mut pieces = audio.chunks(FEED_SAMPLES);

        let mut transcripts: Vec<Transcript> = Vec::new();
        let mut done = 0;
        let mut timed_segments = Some(Vec::new());
        control.progress(done, total);
        loop {
            // Scoring waits out dictation too, and stops on cancel.
            if !control.proceed() {
                return Ok(None);
            }
            let (chunks, last) = match pieces.next() {
                Some(piece) => (chunker.push(piece), false),
                None => (chunker.finish(), true),
            };
            for chunk in chunks {
                let len = chunk.len();
                let chunk = crate::engine_supervisor::Pcm::from(chunk);
                let mut attempts = 0;
                let transcript = loop {
                    if !control.proceed() {
                        return Ok(None);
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
                        return Ok(None);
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
            }
            if last {
                break;
            }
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
    use transcribe_cpp::Segment;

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
