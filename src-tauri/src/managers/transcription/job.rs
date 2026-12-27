//! Background transcription, always chunked: chunks are the unit of
//! progress, of yielding to dictation, and of retry.

mod recovery;
use anyhow::Result;
use log::{debug, info, warn};
use recovery::Attempt;
use std::time::Instant;
use transcribe_cpp::Transcript;

use super::{
    agreed_language, engine_error, post_process_transcription_text, real_time_factor, BatchContext,
    Transcription, TranscriptionManager,
};
use crate::audio_toolkit::chunking::Chunker;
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
    /// `done` of `total` samples are transcribed.
    fn progress(&self, done: usize, total: usize);
}

impl TranscriptionManager {
    /// Transcribe `audio` chunk by chunk with the selected model, one
    /// paragraph per chunk. The flag indicates missing intervals. `None` if `control` stopped it.
    pub fn transcribe_in_chunks(
        &self,
        audio: Vec<f32>,
        control: &dyn ChunkControl,
    ) -> Result<Option<(Transcription, bool)>> {
        let started = Instant::now();
        let total = audio.len();
        if total == 0 {
            return Ok(Some((
                Transcription {
                    text: String::new(),
                    language: None,
                },
                false,
            )));
        }

        self.touch_activity();
        self.initiate_model_load(false);
        // Read once: the model can't change until the job ends.
        let BatchContext {
            settings,
            active_model,
            setup,
            ..
        } = self.batch_context(&audio)?;

        let backend = settings.vad_backend;
        let app_handle = self.app_handle.clone();
        let mut chunker = Chunker::new(Box::new(move || create_detector(backend, &app_handle)));
        let mut pieces = audio.chunks(FEED_SAMPLES);

        let mut transcripts: Vec<Transcript> = Vec::new();
        let mut gaps = Vec::new();
        let mut done = 0;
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
                let completed = recovery::recover(
                    &chunk,
                    done,
                    &mut transcripts,
                    &mut gaps,
                    |part, offset, depth| {
                        let mut attempts = 0;
                        loop {
                            if !control.proceed() {
                                return Ok(Attempt::Cancelled);
                            }
                            attempts += 1;
                            let mark = self.engine.cancel_mark();
                            match self.run_batch(
                                mark,
                                part.to_vec(),
                                &setup.run_options,
                                &active_model,
                            ) {
                                Ok(transcript) => {
                                    if depth > 0 {
                                        debug!(
                                            "Recovered audio at {} (depth {depth})",
                                            recovery::timestamp(offset)
                                        );
                                    }
                                    return Ok(Attempt::Complete(transcript));
                                }
                                Err(EngineError::Cancelled) if attempts < MAX_CHUNK_ATTEMPTS => {
                                    warn!("A background chunk was cancelled; trying it again");
                                }
                                Err(EngineError::Failed(message))
                                    if recovery::incomplete(&message) =>
                                {
                                    warn!(
                                        "Incomplete audio {}–{} (depth {depth}): {message}",
                                        recovery::timestamp(offset),
                                        recovery::timestamp(offset + part.len())
                                    );
                                    return Ok(Attempt::Split);
                                }
                                Err(e) => return Err(engine_error(e)),
                            }
                        }
                    },
                )?;
                if !completed {
                    return Ok(None);
                }
                done += len;
                control.progress(done, total);
            }
            if last {
                break;
            }
        }

        debug!("Transcribed {} chunks in the background", transcripts.len());
        let language = setup.spoken_language(agreed_language(&transcripts).as_deref());
        let mut paragraphs: Vec<String> = transcripts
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
            .collect();

        let partial = !gaps.is_empty();
        if partial {
            let strings =
                crate::tray_i18n::get_tray_translations(Some(settings.app_language.clone()));
            anyhow::ensure!(
                recovery::mark_gaps(
                    &mut paragraphs,
                    gaps,
                    &strings.file_transcription_failed_title
                ),
                "No speech could be transcribed after retrying incomplete output"
            );
        }
        paragraphs.retain(|p| !p.trim().is_empty());

        let elapsed_secs = started.elapsed().as_secs_f64();
        let audio_secs = total as f64 / 16_000.0;
        info!(
            "Background transcription of {:.1}s of audio in {} paragraphs took {:.1}s ({:.1}x real time)",
            audio_secs,
            paragraphs.len(),
            elapsed_secs,
            real_time_factor(audio_secs, elapsed_secs)
        );
        Ok(Some((
            Transcription {
                text: paragraphs.join("\n\n"),
                language: Some(language),
            },
            partial,
        )))
    }
}

#[test]
fn recovery_recognizes_worker_error_strings() {
    use transcribe_cpp::Error;
    for error in [
        Error::OutputTruncated {
            message: "limit".into(),
            partial: None,
        },
        Error::OutputRepetition {
            message: "loop".into(),
            partial: None,
        },
    ] {
        assert!(recovery::incomplete(&error.to_string()));
    }
}
