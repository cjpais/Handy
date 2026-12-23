//! The fixed speech clip the performance benchmark decodes.
//!
//! A short, clean English recording (three sentences, ~6.8 s of 16 kHz mono
//! 16-bit speech) so every model is timed on the same input, independent of
//! the microphone. Synthesized once and embedded in the binary, so benchmarks
//! work offline and never depend on the user having recorded anything.

use std::io::Cursor;

/// 16 kHz mono 16-bit PCM WAV, ~6.8 s of English speech.
const CLIP_WAV: &[u8] = include_bytes!("speech.wav");

/// Decode the bundled clip into the 16 kHz mono f32 samples Handy's engine
/// takes. Panics only if the embedded asset is not the WAV it was built as.
pub fn clip_samples() -> Vec<f32> {
    let mut reader =
        hound::WavReader::new(Cursor::new(CLIP_WAV)).expect("benchmark clip is a valid WAV");
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 16_000, "benchmark clip is 16 kHz");
    assert_eq!(spec.channels, 1, "benchmark clip is mono");
    assert_eq!(
        spec.sample_format,
        hound::SampleFormat::Int,
        "benchmark clip is 16-bit PCM"
    );
    reader
        .samples::<i16>()
        .filter_map(|s| s.ok())
        .map(|s| s as f32 / 32768.0)
        .collect()
}

/// Length of the benchmark clip in seconds.
pub fn clip_audio_secs() -> f64 {
    clip_samples().len() as f64 / 16_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_is_readable_16k_speech_length() {
        let samples = clip_samples();
        assert!(
            (4.0..=12.0).contains(&(samples.len() as f64 / 16_000.0)),
            "clip lasts a few seconds, got {} samples",
            samples.len()
        );
        assert!(samples.iter().any(|s| s.abs() > 0.05), "clip has audio");
    }
}
