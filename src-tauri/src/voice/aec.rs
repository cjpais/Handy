//! Real-time acoustic echo cancellation (WebRTC AEC3 in pure Rust) and
//! lock-free/try-lock far-end reference buffering for Voice Mode.

use aec3::{nodes::audio::AudioFormat, pipelines::linear};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    collections::VecDeque,
    sync::{mpsc, Arc, Mutex},
    thread,
};

pub const VOICE_SAMPLE_RATE: u32 = 16_000;
const AEC3_FRAME_SAMPLES: usize = 160; // 10 ms at 16 kHz
const MAX_FAR_END_SAMPLES: usize = VOICE_SAMPLE_RATE as usize * 2; // 2 s cap

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AecMode {
    #[default]
    WebRtcAec3,
    Bypass,
}

/// Shared 16 kHz mono far-end ring buffer fed from `TtsManager`'s real-time
/// audio playback tap and drained by `WebRtcAec3Canceller` in 10 ms frames.
#[derive(Default)]
pub struct FarEndRing {
    inner: Mutex<FarEndBuffer>,
}

#[derive(Default)]
struct FarEndBuffer {
    samples_16k: VecDeque<f32>,
    resample_phase: f64,
    last_sample: f32,
    has_last: bool,
    recent_rms: f32,
}

impl FarEndRing {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Push far-end speaker PCM at `sample_rate` Hz (typically 22050 Hz from Piper).
    /// Uses `try_lock` so the real-time rodio audio thread never blocks.
    pub fn push_from_playback(&self, samples: &[f32], sample_rate: u32) {
        if samples.is_empty() || sample_rate == 0 {
            return;
        }
        let Ok(mut buf) = self.inner.try_lock() else {
            return;
        };
        buf.push_resampled(samples, sample_rate);
    }

    /// Push far-end samples deterministically (used in unit tests).
    #[cfg(test)]
    pub fn push_blocking(&self, samples: &[f32], sample_rate: u32) {
        if samples.is_empty() || sample_rate == 0 {
            return;
        }
        let mut buf = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        buf.push_resampled(samples, sample_rate);
    }

    pub fn clear(&self) {
        let mut buf = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        buf.samples_16k.clear();
        buf.resample_phase = 0.0;
        buf.has_last = false;
        buf.recent_rms = 0.0;
    }

    /// Drain exactly `frame.len()` 16 kHz samples, zero-filling any shortfall.
    /// Returns true if any non-silence far-end samples were present.
    pub fn pop_frame_16k(&self, frame: &mut [f32]) -> bool {
        let mut buf = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let available = buf.samples_16k.len().min(frame.len());
        let mut energy = 0.0_f32;
        for slot in &mut frame[..available] {
            let s = buf.samples_16k.pop_front().unwrap_or(0.0);
            *slot = s;
            energy += s * s;
        }
        frame[available..].fill(0.0);
        if available > 0 {
            let rms = (energy / frame.len() as f32).sqrt();
            buf.recent_rms = buf.recent_rms * 0.7 + rms * 0.3;
            rms > 1e-4
        } else {
            buf.recent_rms *= 0.7;
            false
        }
    }

    pub fn recent_rms(&self) -> f32 {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recent_rms
    }
}

impl FarEndBuffer {
    fn push_resampled(&mut self, samples: &[f32], sample_rate: u32) {
        if sample_rate == VOICE_SAMPLE_RATE {
            self.samples_16k.extend(samples.iter().copied());
        } else {
            let step = sample_rate as f64 / VOICE_SAMPLE_RATE as f64;
            let mut phase = self.resample_phase;
            let prev = if self.has_last {
                self.last_sample
            } else {
                samples[0]
            };

            while phase < samples.len() as f64 {
                let idx = phase.floor() as isize;
                let frac = (phase - idx as f64) as f32;
                let s0 = if idx <= 0 {
                    if idx == 0 {
                        samples[0]
                    } else {
                        prev
                    }
                } else {
                    samples[idx as usize]
                };
                let s1 = samples[((idx + 1).max(0) as usize).min(samples.len() - 1)];
                self.samples_16k.push_back(s0 + (s1 - s0) * frac);
                phase += step;
            }

            self.resample_phase = phase - samples.len() as f64;
            self.last_sample = *samples.last().unwrap_or(&0.0);
            self.has_last = true;
        }

        if self.samples_16k.len() > MAX_FAR_END_SAMPLES {
            let drop_count = self.samples_16k.len() - MAX_FAR_END_SAMPLES;
            self.samples_16k.drain(..drop_count);
        }
    }
}

pub trait EchoCanceller: Send {
    fn process_capture_16k(&mut self, near_end: &[f32], out: &mut Vec<f32>);
    fn reset(&mut self);
}

pub struct BypassEchoCanceller;

impl EchoCanceller for BypassEchoCanceller {
    fn process_capture_16k(&mut self, near_end: &[f32], out: &mut Vec<f32>) {
        out.extend_from_slice(near_end);
    }

    fn reset(&mut self) {}
}

struct AecFramePair {
    render: [f32; AEC3_FRAME_SAMPLES],
    capture: [f32; AEC3_FRAME_SAMPLES],
}

/// Thread-confined WebRTC AEC3 + HPF + NS processor (zero `unsafe`: the
/// `LinearPipeline` stays strictly on its owning worker thread while
/// `WebRtcAec3Canceller` is `Send`).
pub struct WebRtcAec3Canceller {
    far_end: Arc<FarEndRing>,
    capture_pending: Vec<f32>,
    render_scratch: [f32; AEC3_FRAME_SAMPLES],
    tx: Option<mpsc::SyncSender<AecFramePair>>,
    rx: mpsc::Receiver<[f32; AEC3_FRAME_SAMPLES]>,
    worker: Option<thread::JoinHandle<()>>,
}

impl WebRtcAec3Canceller {
    pub fn new(far_end: Arc<FarEndRing>) -> Result<Self, String> {
        let (tx, worker_rx) = mpsc::sync_channel::<AecFramePair>(2);
        let (worker_tx, rx) = mpsc::sync_channel::<[f32; AEC3_FRAME_SAMPLES]>(2);
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), String>>(1);

        let worker = thread::Builder::new()
            .name("voice-aec3".into())
            .spawn(move || {
                let format = AudioFormat::ten_ms(VOICE_SAMPLE_RATE, 1);
                let mut pipeline = match linear::builder(format, format)
                    .enable_high_pass_filter(true)
                    .enable_noise_suppression(true)
                    .enable_gain_controller2(false)
                    .build()
                {
                    Ok(pipeline) => {
                        let _ = init_tx.send(Ok(()));
                        pipeline
                    }
                    Err(error) => {
                        let _ = init_tx.send(Err(format!(
                            "Failed to initialize WebRTC AEC3 pipeline: {error}"
                        )));
                        return;
                    }
                };

                while let Ok(pair) = worker_rx.recv() {
                    let mut out = [0.0_f32; AEC3_FRAME_SAMPLES];
                    let ok = pipeline.handle_render_frame(&pair.render).is_ok()
                        && pipeline
                            .process_capture_frame(&pair.capture, &mut out)
                            .unwrap_or(false);
                    let reply = if ok { out } else { pair.capture };
                    if worker_tx.send(reply).is_err() {
                        break;
                    }
                }
            })
            .map_err(|error| format!("Failed to spawn WebRTC AEC3 worker: {error}"))?;

        match init_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                let _ = worker.join();
                return Err(error);
            }
            Err(_) => {
                let _ = worker.join();
                return Err("WebRTC AEC3 worker exited during initialization".to_string());
            }
        }

        Ok(Self {
            far_end,
            capture_pending: Vec::with_capacity(AEC3_FRAME_SAMPLES * 4),
            render_scratch: [0.0; AEC3_FRAME_SAMPLES],
            tx: Some(tx),
            rx,
            worker: Some(worker),
        })
    }
}

impl Drop for WebRtcAec3Canceller {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl EchoCanceller for WebRtcAec3Canceller {
    fn process_capture_16k(&mut self, near_end: &[f32], out: &mut Vec<f32>) {
        self.capture_pending.extend_from_slice(near_end);
        let mut consumed = 0usize;
        while self.capture_pending.len() - consumed >= AEC3_FRAME_SAMPLES {
            let mut capture_frame = [0.0_f32; AEC3_FRAME_SAMPLES];
            capture_frame
                .copy_from_slice(&self.capture_pending[consumed..consumed + AEC3_FRAME_SAMPLES]);
            let _ = self.far_end.pop_frame_16k(&mut self.render_scratch);

            let sent = self.tx.as_ref().is_some_and(|tx| {
                tx.send(AecFramePair {
                    render: self.render_scratch,
                    capture: capture_frame,
                })
                .is_ok()
            });
            if sent {
                if let Ok(cleaned) = self.rx.recv() {
                    out.extend_from_slice(&cleaned);
                } else {
                    out.extend_from_slice(&capture_frame);
                }
            } else {
                out.extend_from_slice(&capture_frame);
            }
            consumed += AEC3_FRAME_SAMPLES;
        }
        if consumed > 0 {
            self.capture_pending.drain(..consumed);
        }
    }

    fn reset(&mut self) {
        self.capture_pending.clear();
        self.far_end.clear();
    }
}

pub fn create_echo_canceller(
    mode: AecMode,
    far_end: Arc<FarEndRing>,
) -> Result<Box<dyn EchoCanceller>, String> {
    match mode {
        AecMode::Bypass => Ok(Box::new(BypassEchoCanceller)),
        AecMode::WebRtcAec3 => Ok(Box::new(WebRtcAec3Canceller::new(far_end)?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum: f32 = samples.iter().map(|s| s * s).sum();
        (sum / samples.len() as f32).sqrt()
    }

    #[test]
    fn far_end_ring_resamples_22050_to_16000_accurately() {
        let ring = FarEndRing::new();
        // 100 ms at 22050 Hz -> ~1600 samples at 16000 Hz.
        let src: Vec<f32> = (0..2205).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        ring.push_blocking(&src, 22_050);

        let mut drained = Vec::new();
        let mut frame = [0.0_f32; AEC3_FRAME_SAMPLES];
        for _ in 0..10 {
            if ring.pop_frame_16k(&mut frame) {
                drained.extend_from_slice(&frame);
            }
        }
        assert_eq!(drained.len(), 1600);
        assert!(rms(&drained) > 0.25);
    }

    #[test]
    fn webrtc_aec3_attenuates_delayed_far_end_echo() {
        let ring = FarEndRing::new();
        let mut aec = WebRtcAec3Canceller::new(Arc::clone(&ring)).unwrap();

        // Feed 1.2 seconds of pseudo-speech multi-tone render signal and an echo delayed by 20 ms.
        let delay_samples = 320; // 20 ms at 16 kHz
        let total = VOICE_SAMPLE_RATE as usize * 12 / 10;
        let render: Vec<f32> = (0..total)
            .map(|i| {
                let t = i as f32 / VOICE_SAMPLE_RATE as f32;
                0.25 * (2.0 * std::f32::consts::PI * 320.0 * t).sin()
                    + 0.15 * (2.0 * std::f32::consts::PI * 780.0 * t).sin()
                    + 0.10 * (2.0 * std::f32::consts::PI * 1450.0 * t).cos()
            })
            .collect();
        let capture: Vec<f32> = (0..total)
            .map(|i| {
                if i >= delay_samples {
                    render[i - delay_samples] * 0.5
                } else {
                    0.0
                }
            })
            .collect();

        let mut cleaned = Vec::with_capacity(total);
        for chunk_idx in 0..(total / AEC3_FRAME_SAMPLES) {
            let start = chunk_idx * AEC3_FRAME_SAMPLES;
            let end = start + AEC3_FRAME_SAMPLES;
            ring.push_blocking(&render[start..end], VOICE_SAMPLE_RATE);
            aec.process_capture_16k(&capture[start..end], &mut cleaned);
        }

        // Compare RMS on the final 300 ms after AEC3 adapts.
        let tail_start = cleaned.len().saturating_sub(4800);
        let raw_echo_rms = rms(&capture[tail_start..cleaned.len()]);
        let residual_rms = rms(&cleaned[tail_start..]);
        assert!(
            residual_rms < raw_echo_rms * 0.35,
            "expected AEC3 echo attenuation: raw_rms={raw_echo_rms:.4}, residual_rms={residual_rms:.4}"
        );
    }

    #[test]
    fn bypass_canceller_is_identity() {
        let mut aec = BypassEchoCanceller;
        let input = vec![0.1, -0.2, 0.3];
        let mut out = Vec::new();
        aec.process_capture_16k(&input, &mut out);
        assert_eq!(out, input);
    }
}
