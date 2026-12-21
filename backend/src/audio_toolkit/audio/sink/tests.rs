use super::{AudioFrameCallback, CaptureSink, CaptureVad, LevelCallback, VadPolicy};
use crate::audio_toolkit::vad::{VadFrame, VoiceActivityDetector};
use handy_recorder::{AudioChunk, Sink};
use std::sync::{mpsc, Arc, Mutex};

#[derive(Default)]
struct ScriptedVad {
    frame_samples: usize,
    hangover: Arc<Mutex<Option<usize>>>,
    resets: Arc<Mutex<usize>>,
}

impl VoiceActivityDetector for ScriptedVad {
    fn push_frame<'a>(&'a mut self, frame: &'a [f32]) -> anyhow::Result<VadFrame<'a>> {
        Ok(if frame[0].abs() > 0.01 {
            VadFrame::Speech(frame)
        } else {
            VadFrame::Noise
        })
    }

    fn frame_samples(&self) -> usize {
        self.frame_samples
    }

    fn set_hangover_frames(&mut self, frames: usize) {
        *self.hangover.lock().unwrap() = Some(frames);
    }

    fn reset(&mut self) {
        *self.resets.lock().unwrap() += 1;
    }
}

const FRAME: usize = 4;

struct Harness {
    sink: CaptureSink,
    ready: mpsc::Receiver<()>,
    fed: Arc<Mutex<Vec<f32>>>,
    hangover: Arc<Mutex<Option<usize>>>,
    resets: Arc<Mutex<usize>>,
}

fn harness(policy: VadPolicy) -> Harness {
    let vad = ScriptedVad {
        frame_samples: FRAME,
        ..Default::default()
    };
    let hangover = Arc::clone(&vad.hangover);
    let resets = Arc::clone(&vad.resets);
    let fed = Arc::new(Mutex::new(Vec::new()));
    let on_audio: AudioFrameCallback = {
        let fed = Arc::clone(&fed);
        Arc::new(move |frame: &[f32]| fed.lock().unwrap().extend_from_slice(frame))
    };
    let on_levels: LevelCallback = Arc::new(|_| {});
    let (ready_tx, ready) = mpsc::channel();
    let sink = CaptureSink::new(
        CaptureVad::new(Box::new(vad), 10, 20),
        policy,
        on_levels,
        on_audio,
        ready_tx,
    );
    Harness {
        sink,
        ready,
        fed,
        hangover,
        resets,
    }
}

fn chunk(samples: &[f32], valid_frames: usize) -> AudioChunk<'_> {
    AudioChunk {
        samples,
        sample_rate: 16_000,
        channels: 1,
        valid_frames,
    }
}

#[test]
fn readiness_fires_once_on_the_first_chunk() {
    let mut h = harness(VadPolicy::Disabled);
    assert!(h.ready.try_recv().is_err());

    h.sink.process_chunk(chunk(&[0.0; FRAME], FRAME));
    h.sink.process_chunk(chunk(&[0.0; FRAME], FRAME));

    assert!(h.ready.try_recv().is_ok());
    // The sender is gone after the first chunk, so a second signal can't come.
    assert_eq!(h.ready.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

#[test]
fn readiness_waiter_wakes_when_a_recording_ends_without_audio() {
    let h = harness(VadPolicy::Offline);
    let _ = h.sink.finish();
    assert!(h.ready.recv().is_err());
}

#[test]
fn disabled_vad_keeps_every_real_sample_and_drops_padding() {
    let mut h = harness(VadPolicy::Disabled);
    h.sink.process_chunk(chunk(&[1.0, 0.0, 2.0, 0.0], FRAME));
    // Final chunk: one real frame, three of zero padding.
    h.sink.process_chunk(chunk(&[3.0, 0.0, 0.0, 0.0], 1));

    let expected = vec![1.0, 0.0, 2.0, 0.0, 3.0];
    assert_eq!(*h.fed.lock().unwrap(), expected);
    assert_eq!(h.sink.finish().samples, expected);
    assert_eq!(
        *h.resets.lock().unwrap(),
        0,
        "a disabled policy leaves VAD alone"
    );
}

#[test]
fn a_recording_of_only_zeros_is_silent_input() {
    let mut h = harness(VadPolicy::Offline);
    h.sink.process_chunk(chunk(&[0.0; FRAME], FRAME));
    h.sink.process_chunk(chunk(&[0.0; FRAME], FRAME));
    assert!(h.sink.finish().input_silent);
}

#[test]
fn a_recording_stopped_before_any_audio_is_not_silent_input() {
    // A quick tap that ends before the device delivers its first chunk says
    // nothing about the microphone.
    let h = harness(VadPolicy::Offline);
    assert!(!h.sink.finish().input_silent);
}

#[test]
fn sound_counts_even_when_vad_drops_it() {
    let mut h = harness(VadPolicy::Offline);
    // Noise to the detector (its first sample is zero), but not silence.
    h.sink.process_chunk(chunk(&[0.0, 0.01, 0.0, 0.0], FRAME));
    let captured = h.sink.finish();
    assert!(captured.samples.is_empty());
    assert!(!captured.input_silent);
}

#[test]
fn quiet_recordings_reach_live_and_batch_asr_at_the_same_higher_level() {
    for policy in [
        VadPolicy::Disabled,
        VadPolicy::Offline,
        VadPolicy::Streaming,
    ] {
        let mut h = harness(policy);
        for _ in 0..400 {
            h.sink
                .process_chunk(chunk(&[0.005, -0.005, 0.002, -0.002], FRAME));
        }
        let samples = h.sink.finish().samples;
        assert_eq!(*h.fed.lock().unwrap(), samples);
        if policy == VadPolicy::Disabled {
            assert_eq!(samples.len(), 1600);
        } else {
            assert!(samples.len() < 1600);
        }
        let last = samples.last_chunk::<FRAME>().expect("audible speech");
        assert!(last[0] > 0.01 && last[0] <= 0.04);
        assert!(last[1] < -0.01);
    }
}

#[test]
fn quiet_gain_preserves_silence_and_does_not_clip_sudden_loud_speech() {
    let mut h = harness(VadPolicy::Disabled);
    let noise = [0.0005, -0.0005, 0.0, 0.0];
    h.sink.process_chunk(chunk(&noise, FRAME));
    for _ in 0..800 {
        h.sink.process_chunk(chunk(&[0.004; FRAME], FRAME));
    }
    h.sink.process_chunk(chunk(&[0.2, -0.2, 0.1, -0.1], FRAME));
    h.sink.process_chunk(chunk(&[0.0; FRAME], FRAME));
    h.sink.process_chunk(chunk(&[1.0, -1.0, 0.5, -0.5], FRAME));
    let samples = h.sink.finish().samples;
    assert_eq!(&samples[..FRAME], &noise);
    assert_eq!(&samples[3204..3208], &[0.2, -0.2, 0.1, -0.1]);
    assert_eq!(
        &samples[samples.len() - 8..],
        &[0.0, 0.0, 0.0, 0.0, 1.0, -1.0, 0.5, -0.5]
    );
}

#[test]
fn vad_keeps_speech_frames_only() {
    let mut h = harness(VadPolicy::Offline);
    h.sink.process_chunk(chunk(&[1.0; FRAME], FRAME));
    h.sink.process_chunk(chunk(&[0.0; FRAME], FRAME));
    h.sink.process_chunk(chunk(&[2.0; FRAME], FRAME));

    let expected = [[1.0; FRAME], [2.0; FRAME]].concat();
    assert_eq!(*h.fed.lock().unwrap(), expected);
    assert_eq!(h.sink.finish().samples, expected);
}

#[test]
fn each_recording_resets_the_detector_with_its_policys_hangover() {
    let offline = harness(VadPolicy::Offline);
    assert_eq!(*offline.hangover.lock().unwrap(), Some(10));
    assert_eq!(*offline.resets.lock().unwrap(), 1);

    let streaming = harness(VadPolicy::Streaming);
    assert_eq!(*streaming.hangover.lock().unwrap(), Some(20));
    assert_eq!(*streaming.resets.lock().unwrap(), 1);
}

#[test]
fn finish_returns_the_detector_for_the_next_recording() {
    let h = harness(VadPolicy::Offline);
    let captured = h.sink.finish();
    assert_eq!(captured.vad.frame_samples(), FRAME);
    assert_eq!(captured.vad.hangover_for(VadPolicy::Streaming), 20);
}

#[test]
fn pause_chunk_drain_preserves_order_and_returns_only_the_tail() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let mut sink = harness(VadPolicy::Offline)
        .sink
        .with_pause_chunks(Some((400, tx)));
    for sample in [1.0, 2.0] {
        for _ in 0..1600 {
            sink.process_chunk(chunk(&[sample; FRAME], FRAME));
        }
        for _ in 0..1600 {
            sink.process_chunk(chunk(&[0.0; FRAME], FRAME));
        }
    }
    sink.process_chunk(chunk(&[3.0; FRAME], FRAME));
    assert_eq!(rx.try_recv().unwrap(), vec![1.0; 6400]);
    assert_eq!(rx.try_recv().unwrap(), vec![2.0; 6400]);
    assert_eq!(sink.finish().samples, vec![3.0; FRAME]);
    assert_eq!(
        rx.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Disconnected)
    );
}

#[test]
fn full_pause_queue_keeps_samples_for_the_tail() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let mut sink = harness(VadPolicy::Offline)
        .sink
        .with_pause_chunks(Some((400, tx)));
    for sample in [1.0, 2.0] {
        for _ in 0..1600 {
            sink.process_chunk(chunk(&[sample; FRAME], FRAME));
        }
        for _ in 0..1600 {
            sink.process_chunk(chunk(&[0.0; FRAME], FRAME));
        }
    }
    assert_eq!(rx.try_recv().unwrap(), vec![1.0; 6400]);
    assert_eq!(sink.finish().samples, vec![2.0; 6400]);
}
