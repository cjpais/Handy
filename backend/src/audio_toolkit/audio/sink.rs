use std::sync::{mpsc, Arc};

use handy_recorder::{AudioChunk, Sink};

use crate::audio_toolkit::{
    audio::AudioVisualiser,
    constants,
    vad::{VadFrame, VoiceActivityDetector},
};

/// How 16 kHz mono frames should be filtered for one recording session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VadPolicy {
    /// Bypass VAD and forward every frame.
    Disabled,
    /// Current offline-tuned VAD profile.
    Offline,
    /// VAD profile with a longer post-speech tail for streaming-capable models.
    Streaming,
}

/// A single VAD engine plus the two hangover-tail lengths its smoothing wrapper
/// should use. The offline and streaming policies are never active
/// concurrently, so one detector is reconfigured per recording rather than
/// kept as two resident engines.
pub struct CaptureVad {
    detector: Box<dyn VoiceActivityDetector>,
    offline_hangover_frames: usize,
    streaming_hangover_frames: usize,
}

impl CaptureVad {
    pub fn new(
        detector: Box<dyn VoiceActivityDetector>,
        offline_hangover_frames: usize,
        streaming_hangover_frames: usize,
    ) -> Self {
        assert!(
            detector.frame_samples() > 0,
            "VAD frame size must be non-zero"
        );
        Self {
            detector,
            offline_hangover_frames,
            streaming_hangover_frames,
        }
    }

    /// Samples per detector frame; the recorder delivers chunks of this size.
    pub fn frame_samples(&self) -> usize {
        self.detector.frame_samples()
    }

    /// Post-speech hangover tail (in detector frames) for the given policy.
    /// `Disabled` never reaches the detector, so it maps to the offline value.
    fn hangover_for(&self, policy: VadPolicy) -> usize {
        match policy {
            VadPolicy::Streaming => self.streaming_hangover_frames,
            VadPolicy::Offline | VadPolicy::Disabled => self.offline_hangover_frames,
        }
    }
}

/// Receives spectrum levels for the recording overlay.
pub type LevelCallback = Arc<dyn Fn(Vec<f32>) + Send + Sync + 'static>;
/// Receives each 16 kHz mono frame that passes the recording's VAD policy, in
/// order. Used to feed live streaming transcription as audio arrives.
pub type AudioFrameCallback = Arc<dyn Fn(&[f32]) + Send + Sync + 'static>;

/// Tracks raw VAD decisions at the recorder's sample rate.
struct PauseChunkTracker {
    pause_samples: usize,
    voiced_samples: usize,
    silence_samples: usize,
}

impl PauseChunkTracker {
    fn new(pause_ms: u64) -> Self {
        Self {
            pause_samples: pause_ms.clamp(400, 5000) as usize
                * constants::WHISPER_SAMPLE_RATE as usize
                / 1000,
            voiced_samples: 0,
            silence_samples: 0,
        }
    }

    fn observe(&mut self, voiced: bool, samples: usize) -> bool {
        const MIN_VOICE_SAMPLES: usize = constants::WHISPER_SAMPLE_RATE as usize * 400 / 1000;
        if voiced {
            self.voiced_samples = self.voiced_samples.saturating_add(samples);
            self.silence_samples = 0;
        } else {
            self.silence_samples = self.silence_samples.saturating_add(samples);
        }
        if self.silence_samples >= self.pause_samples {
            let flush = self.voiced_samples >= MIN_VOICE_SAMPLES;
            self.voiced_samples = 0;
            self.silence_samples = 0;
            flush
        } else {
            false
        }
    }
}

pub(crate) type PauseChunks = (u64, tokio::sync::mpsc::Sender<Vec<f32>>);

/// What a finished recording hands back.
pub struct CapturedAudio {
    /// 16 kHz mono samples that passed the VAD policy.
    pub samples: Vec<f32>,
    /// Every sample received (pre-VAD) was exactly zero, e.g. a muted mic.
    /// False when no audio arrived at all.
    pub input_silent: bool,
    /// The detector the recording borrowed, for the next one.
    pub vad: CaptureVad,
}

/// One recording's consumer of 16 kHz mono audio from handy-recorder. Runs on
/// the recorder's delivery thread, never the real-time audio thread, so it
/// can run VAD inline. Chunks are exactly one VAD frame long.
pub struct CaptureSink {
    vad: CaptureVad,
    policy: VadPolicy,
    preamp: QuietPreamp,
    visualizer: AudioVisualiser,
    on_levels: LevelCallback,
    on_audio: AudioFrameCallback,
    /// Signalled on the first chunk: the device is delivering audio. Silence
    /// counts; readiness is not speech.
    ready: Option<mpsc::Sender<()>>,
    samples: Vec<f32>,
    heard_sound: bool,
    pause_chunks: Option<(PauseChunkTracker, tokio::sync::mpsc::Sender<Vec<f32>>)>,
}

/// Spectrum window at 16 kHz: 32 ms, near the overlay's ~30 Hz refresh.
const VISUALIZER_WINDOW: usize = 512;
const VISUALIZER_BUCKETS: usize = 16;

struct QuietPreamp {
    gain: f32,
    buffer: Vec<f32>,
}

impl QuietPreamp {
    fn apply<'a>(&'a mut self, frame: &'a [f32], valid: usize) -> &'a [f32] {
        const MAX_GAIN: f32 = 6.0;
        const TARGET_PEAK: f32 = 0.08;
        const NOISE_FLOOR: f32 = 0.001;
        const FULL_GAIN_AT: f32 = 0.004;
        const RISE_SAMPLES: f32 = constants::WHISPER_SAMPLE_RATE as f32 * 0.064;
        const FALL_SAMPLES: usize = constants::WHISPER_SAMPLE_RATE as usize * 4 / 1000;

        let peak = frame[..valid].iter().fold(0.0_f32, |p, x| p.max(x.abs()));
        if peak <= NOISE_FLOOR || peak >= TARGET_PEAK {
            self.gain = 1.0;
            return frame;
        }

        let activity = ((peak - NOISE_FLOOR) / (FULL_GAIN_AT - NOISE_FLOOR)).min(1.0);
        let target = 1.0 + activity * ((TARGET_PEAK / peak).clamp(1.0, MAX_GAIN) - 1.0);
        let gain_ceiling = TARGET_PEAK / peak;
        let start = self.gain.min(gain_ceiling);
        self.gain = (start + (MAX_GAIN - 1.0) * valid as f32 / RISE_SAMPLES).min(target);
        let ramp = if start > self.gain {
            valid.min(FALL_SAMPLES)
        } else {
            valid
        };
        let step = (self.gain - start) / ramp as f32;
        self.buffer.clear();
        self.buffer.extend(
            frame
                .iter()
                .enumerate()
                .map(|(i, &sample)| sample * (start + step * (i + 1).min(ramp) as f32)),
        );
        &self.buffer
    }
}

impl CaptureSink {
    /// A sink for one recording. Resets the detector and applies the policy's
    /// hangover tail, so no state carries over from the previous recording.
    pub fn new(
        mut vad: CaptureVad,
        policy: VadPolicy,
        on_levels: LevelCallback,
        on_audio: AudioFrameCallback,
        ready: mpsc::Sender<()>,
    ) -> Self {
        if policy != VadPolicy::Disabled {
            let hangover = vad.hangover_for(policy);
            vad.detector.set_hangover_frames(hangover);
            vad.detector.reset();
        }
        Self {
            preamp: QuietPreamp {
                gain: 1.0,
                buffer: Vec::with_capacity(vad.frame_samples()),
            },
            vad,
            policy,
            visualizer: AudioVisualiser::new(
                constants::WHISPER_SAMPLE_RATE,
                VISUALIZER_WINDOW,
                VISUALIZER_BUCKETS,
                400.0,
                4000.0,
            ),
            on_levels,
            on_audio,
            ready: Some(ready),
            samples: Vec::new(),
            heard_sound: false,
            pause_chunks: None,
        }
    }

    pub(crate) fn with_pause_chunks(mut self, chunks: Option<PauseChunks>) -> Self {
        if let Some((pause_ms, sender)) = chunks {
            if self.policy == VadPolicy::Disabled {
                self.vad.detector.reset();
            }
            self.pause_chunks = Some((PauseChunkTracker::new(pause_ms), sender));
        }
        self
    }

    /// The detector, from a sink that never recorded (its start failed).
    pub fn into_vad(self) -> CaptureVad {
        self.vad
    }

    /// Hands back the recording and the detector. Logs what VAD still held
    /// back when the recording stopped.
    pub fn finish(self) -> CapturedAudio {
        // Diagnostic for audio still withheld when capture stopped; it is not
        // conclusive in either direction.
        if self.policy != VadPolicy::Disabled {
            if let Some(report) = self.vad.detector.tail_report() {
                log::debug!(
                    "VAD at stop: withheld tail {} frames (~{}ms, {} voiced), in_speech={}, onset_counter={}, hangover_counter={}",
                    report.withheld_frames,
                    report.withheld_frames * self.vad.frame_samples() * 1000
                        / constants::WHISPER_SAMPLE_RATE as usize,
                    report.withheld_voiced_frames,
                    report.in_speech,
                    report.onset_counter,
                    report.hangover_counter
                );
            }
        }
        CapturedAudio {
            samples: self.samples,
            // `ready` is spent on the first chunk, so `None` means audio came.
            input_silent: self.ready.is_none() && !self.heard_sound,
            vad: self.vad,
        }
    }

    fn emit(samples: &mut Vec<f32>, on_audio: &AudioFrameCallback, frame: &[f32]) {
        samples.extend_from_slice(frame);
        on_audio(frame);
    }
}

impl Sink for CaptureSink {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>) {
        if let Some(ready) = self.ready.take() {
            let _ = ready.send(());
        }
        if !self.heard_sound && !chunk.is_digital_silence() {
            self.heard_sound = true;
        }

        // Mono by construction: the recorder mixes down or picks one channel.
        let real = &chunk.samples[..chunk.valid_frames];
        if let Some(levels) = self.visualizer.feed(real) {
            (self.on_levels)(levels);
        }

        let frame = self.preamp.apply(chunk.samples, chunk.valid_frames);
        let filter_audio = self.policy != VadPolicy::Disabled;
        if !filter_audio {
            Self::emit(&mut self.samples, &self.on_audio, &frame[..real.len()]);
            if self.pause_chunks.is_none() {
                return;
            }
        }

        // The detector needs whole frames, so the final chunk goes in with its
        // zero padding; at most one frame of silence reaches the recording.
        let speech = match self.vad.detector.push_frame(frame) {
            Ok(VadFrame::Speech(frame)) => {
                if filter_audio {
                    Self::emit(&mut self.samples, &self.on_audio, frame);
                }
                true
            }
            Ok(VadFrame::Noise) => false,
            Err(_) => {
                if filter_audio {
                    Self::emit(&mut self.samples, &self.on_audio, frame);
                }
                true
            }
        };
        if let Some((tracker, sender)) = &mut self.pause_chunks {
            let voiced = self.vad.detector.last_frame_voiced().unwrap_or(speech);
            if tracker.observe(voiced, real.len()) && !self.samples.is_empty() {
                // A busy decoder leaves the audio here for the next pause or final tail.
                if let Ok(permit) = sender.try_reserve() {
                    permit.send(std::mem::take(&mut self.samples));
                    // Pre-roll frames before this boundary belong to the drained take.
                    self.vad.detector.reset();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod pause_tests {
    use super::*;

    fn samples(ms: usize) -> usize {
        ms * constants::WHISPER_SAMPLE_RATE as usize / 1000
    }

    #[test]
    fn short_blips_do_not_accumulate_across_long_pauses() {
        let mut tracker = PauseChunkTracker::new(1200);
        for _ in 0..3 {
            assert!(!tracker.observe(true, samples(200)));
            assert!(!tracker.observe(false, samples(1200)));
        }
    }

    #[test]
    fn uses_consecutive_silence_and_flushes_once_per_utterance() {
        let mut tracker = PauseChunkTracker::new(1200);
        assert!(!tracker.observe(true, samples(200)));
        assert!(!tracker.observe(false, samples(800)));
        assert!(!tracker.observe(true, samples(200)));
        assert!(!tracker.observe(false, samples(1199)));
        assert!(tracker.observe(false, samples(1)));
        assert!(!tracker.observe(false, samples(2400)));
        assert!(!tracker.observe(true, samples(400)));
        assert!(tracker.observe(false, samples(1200)));
    }

    #[test]
    fn clamps_pause_duration() {
        for (pause, expected) in [(0, 400), (u64::MAX, 5000)] {
            let mut tracker = PauseChunkTracker::new(pause);
            tracker.observe(true, samples(400));
            assert!(!tracker.observe(false, samples(expected - 1)));
            assert!(tracker.observe(false, samples(1)));
        }
    }
}
