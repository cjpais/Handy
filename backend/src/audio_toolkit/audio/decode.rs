//! Decodes a file's audio (or a video's sound track) to 16 kHz mono, the
//! format every recording is transcribed and kept in.

use anyhow::{anyhow, Context, Result};
use log::{debug, warn};
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Indexing, Resampler};
use sha2::{Digest, Sha256};
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::sync::LazyLock;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecRegistry, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia_adapter_libopus::OpusDecoder;

use crate::audio_toolkit::constants::WHISPER_SAMPLE_RATE;

/// Frames the resampler takes per step.
const RESAMPLER_CHUNK_FRAMES: usize = 1024;

/// Symphonia's decoders plus libopus for Opus.
fn codecs() -> &'static CodecRegistry {
    static CODECS: LazyLock<CodecRegistry> = LazyLock::new(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_all::<OpusDecoder>();
        registry
    });
    &CODECS
}

const MAX_AUDIO_FILE_BYTES: u64 = 512 * 1024 * 1024;

fn open_audio_file(path: &Path, reject_symlinks: bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let flags = if reject_symlinks {
            libc::O_NOFOLLOW_ANY
        } else {
            0
        };
        options.custom_flags(libc::O_NONBLOCK | flags);
    }
    let file = options
        .open(path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    let metadata = file.metadata()?;
    anyhow::ensure!(metadata.is_file(), "Audio input must be a regular file");
    anyhow::ensure!(
        metadata.len() <= MAX_AUDIO_FILE_BYTES,
        "Audio input exceeds the 512 MiB limit"
    );
    Ok(file)
}

/// The whole of `path`'s first audio track, downmixed to mono and resampled
/// to 16 kHz.
pub fn decode_audio_file(path: &Path) -> Result<Vec<f32>> {
    let mut samples = Vec::new();
    decode_audio_source_until(path, open_audio_file(path, false)?, || true, &mut |block| {
        samples.extend_from_slice(block);
        Ok(())
    })?;
    Ok(samples)
}

pub(crate) fn decode_audio_file_until(
    path: &Path,
    proceed: impl Fn() -> bool,
) -> Result<Option<super::Recording>> {
    let file = open_audio_file(path, false)?;
    super::Recording::decode(|emit| decode_audio_source_until(path, file, proceed, emit))
}

pub(crate) fn hash_watched_audio_file(
    path: &Path,
    validate: impl Fn(&Metadata) -> Result<()>,
) -> Result<String> {
    let file = open_audio_file(path, true)?;
    validate(&file.metadata()?)?;
    let mut hasher = Sha256::new();
    let len = io::copy(&mut (&file).take(MAX_AUDIO_FILE_BYTES + 1), &mut hasher)?;
    anyhow::ensure!(
        len <= MAX_AUDIO_FILE_BYTES,
        "Audio input exceeds the 512 MiB limit"
    );
    validate(&file.metadata()?)?;
    Ok(format!("{:x}", hasher.finalize()))
}

pub(crate) fn decode_watched_audio_file_until(
    path: &Path,
    expected_hash: &str,
    proceed: impl Fn() -> bool,
    validate: impl Fn(&Metadata) -> Result<()>,
) -> Result<Option<super::Recording>> {
    let file = open_audio_file(path, true)?;
    let metadata = file.metadata()?;
    validate(&metadata)?;
    if !proceed() {
        return Ok(None);
    }
    // Decode the same bytes whose hash was verified, even if the source changes.
    let mut snapshot = tempfile::tempfile()?;
    let mut source = (&file).take(MAX_AUDIO_FILE_BYTES + 1);
    let mut hash = Sha256::new();
    let mut block = [0; 64 * 1024];
    loop {
        if !proceed() {
            return Ok(None);
        }
        let n = source.read(&mut block)?;
        if n == 0 {
            break;
        }
        anyhow::ensure!(source.limit() > 0, "Audio input exceeds the 512 MiB limit");
        hash.update(&block[..n]);
        snapshot.write_all(&block[..n])?;
    }
    anyhow::ensure!(
        format!("{:x}", hash.finalize()) == expected_hash,
        "Watched import source changed"
    );
    validate(&file.metadata()?)?;
    snapshot.rewind()?;
    let samples =
        super::Recording::decode(|emit| decode_audio_source_until(path, snapshot, proceed, emit))?;
    validate(&file.metadata()?)?;
    Ok(samples)
}

fn decode_audio_source_until(
    path: &Path,
    input: impl MediaSource + 'static,
    proceed: impl Fn() -> bool,
    emit: &mut dyn FnMut(&[f32]) -> Result<()>,
) -> Result<Option<()>> {
    let source = MediaSourceStream::new(Box::new(input), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe()
        .format(
            &hint,
            source,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| anyhow!("Not a supported audio or video file: {}", e))?
        .format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("The file has no audio track"))?;
    let track_id = track.id;
    let mut decoder = codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| anyhow!("The file's audio format is not supported: {}", e))?;

    // Built on the first packet, which gives the sample rate.
    let mut resampled: Option<Resampled> = None;
    let mut buffer: Option<SampleBuffer<f32>> = None;
    let mut emitted = 0;

    loop {
        if !proceed() {
            return Ok(None);
        }
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            // The end of the stream.
            Err(SymphoniaError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                break
            }
            Err(e) => return Err(anyhow!("Failed to read the file: {}", e)),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // A damaged packet loses only its own audio.
            Err(SymphoniaError::DecodeError(e)) => {
                warn!("Skipping an undecodable packet: {}", e);
                continue;
            }
            Err(e) => return Err(anyhow!("Failed to decode the file: {}", e)),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let resampled = match &mut resampled {
            None => resampled.insert(Resampled::new(spec.rate)?),
            Some(r) if r.rate != spec.rate => {
                return Err(anyhow!("The file's sample rate changes partway through"));
            }
            Some(r) => r,
        };
        let packet_frames = decoded.capacity() as u64;
        if buffer
            .as_ref()
            .is_none_or(|b| b.capacity() < decoded.capacity() * channels)
        {
            buffer = Some(SampleBuffer::new(packet_frames, spec));
        }
        let buffer = buffer.as_mut().expect("buffer was just sized");
        buffer.copy_interleaved_ref(decoded);
        resampled.push(
            buffer
                .samples()
                .chunks_exact(channels)
                .map(|frame| frame.iter().sum::<f32>() / channels as f32),
        )?;
        emit(&resampled.output)?;
        emitted += resampled.output.len();
        resampled.output.clear();
    }

    let resampled = resampled.ok_or_else(|| anyhow!("The file has no audio"))?;
    debug!(
        "Decoded {:.1}s of audio at {} Hz from {}",
        resampled.input_len as f64 / resampled.rate as f64,
        resampled.rate,
        path.display()
    );
    emit(&resampled.finish(emitted)?)?;
    Ok(Some(()))
}

/// Mono audio at the file's rate in, 16 kHz out, one resampler step at a
/// time, so the file's audio is never held whole at its own rate.
struct Resampled {
    rate: u32,
    /// Input frames taken in so far.
    input_len: usize,
    /// `None` when the file is already at 16 kHz.
    stage: Option<Stage>,
    output: Vec<f32>,
}

struct Stage {
    resampler: Fft<f32>,
    /// Input not yet resampled: less than one step, plus the latest packet.
    pending: Vec<f32>,
    /// One step's output.
    scratch: Vec<f32>,
    /// Output frames of the resampler's delay still to drop.
    delay_left: usize,
}

impl Resampled {
    fn new(rate: u32) -> Result<Self> {
        let target = WHISPER_SAMPLE_RATE as usize;
        let stage = if rate as usize == target {
            None
        } else {
            let resampler = Fft::<f32>::new(
                rate as usize,
                target,
                RESAMPLER_CHUNK_FRAMES,
                1,
                FixedSync::Input,
            )
            .map_err(|e| anyhow!("Failed to set up resampling from {} Hz: {}", rate, e))?;
            Some(Stage {
                pending: Vec::with_capacity(2 * resampler.input_frames_max()),
                scratch: vec![0.0; resampler.output_frames_max()],
                delay_left: resampler.output_delay(),
                resampler,
            })
        };
        Ok(Self {
            rate,
            input_len: 0,
            stage,
            output: Vec::new(),
        })
    }

    /// The 16 kHz length of `input_len` frames at the file's rate.
    fn expected_len(&self, input_len: usize) -> usize {
        match &self.stage {
            Some(stage) => (stage.resampler.resample_ratio() * input_len as f64).ceil() as usize,
            None => input_len,
        }
    }

    fn push(&mut self, samples: impl Iterator<Item = f32>) -> Result<()> {
        let Some(stage) = self.stage.as_mut() else {
            let before = self.output.len();
            self.output.extend(samples);
            self.input_len += self.output.len() - before;
            return Ok(());
        };
        let before = stage.pending.len();
        stage.pending.extend(samples);
        self.input_len += stage.pending.len() - before;
        let mut taken = 0;
        while stage.pending.len() - taken >= stage.resampler.input_frames_next() {
            taken += stage.step(taken, None, &mut self.output)?;
        }
        stage.pending.drain(..taken);
        Ok(())
    }

    fn finish(mut self, emitted: usize) -> Result<Vec<f32>> {
        let expected = self.expected_len(self.input_len).saturating_sub(emitted);
        let Some(mut stage) = self.stage.take() else {
            return Ok(self.output);
        };
        let left = stage.pending.len();
        if left > 0 {
            stage.step(0, Some(left), &mut self.output)?;
        }
        // The resampler holds back its delay's worth; silence pushes it out.
        while self.output.len() < expected {
            stage.step(0, Some(0), &mut self.output)?;
        }
        self.output.truncate(expected);
        Ok(self.output)
    }
}

impl Stage {
    /// Resamples one step of `pending` from `offset` (or only `partial` of
    /// it, padded with silence) into `output`. Returns the frames it took.
    fn step(
        &mut self,
        offset: usize,
        partial: Option<usize>,
        output: &mut Vec<f32>,
    ) -> Result<usize> {
        let input = InterleavedSlice::new(&self.pending[..], 1, self.pending.len())
            .map_err(|e| anyhow!("Failed to resample: {}", e))?;
        let scratch_len = self.scratch.len();
        let mut out = InterleavedSlice::new_mut(&mut self.scratch[..], 1, scratch_len)
            .map_err(|e| anyhow!("Failed to resample: {}", e))?;
        let mut indexing = Indexing::new().input_offset(offset);
        indexing.partial_len = partial;
        let (taken, produced) = self
            .resampler
            .process_into_buffer(&input, &mut out, Some(&indexing))
            .map_err(|e| anyhow!("Failed to resample: {}", e))?;
        let dropped = self.delay_left.min(produced);
        self.delay_left -= dropped;
        output.extend_from_slice(&self.scratch[dropped..produced]);
        Ok(taken)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hound::{SampleFormat, WavSpec, WavWriter};

    #[test]
    fn opens_only_regular_files_within_the_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audio.wav");
        let file = File::create(&path).unwrap();
        assert!(open_audio_file(&path, false).is_ok());
        file.set_len(MAX_AUDIO_FILE_BYTES + 1).unwrap();
        assert!(open_audio_file(&path, false)
            .unwrap_err()
            .to_string()
            .contains("512 MiB"));
        assert!(open_audio_file(dir.path(), false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_fifo_without_waiting_for_a_writer() {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fifo");
        let raw_path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: raw_path is a live nul-terminated path in the temporary directory.
        assert_eq!(unsafe { libc::mkfifo(raw_path.as_ptr(), 0o600) }, 0);
        assert!(open_audio_file(&path, false)
            .unwrap_err()
            .to_string()
            .contains("regular file"));
    }

    #[test]
    fn stereo_44k_file_becomes_16k_mono() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo.wav");
        let spec = WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut writer = WavWriter::create(&path, spec).unwrap();
        for sample in tone(44_100, 88_200) {
            let value = (sample * i16::MAX as f32) as i16;
            writer.write_sample(value).unwrap();
            writer.write_sample(value).unwrap();
        }
        writer.finalize().unwrap();

        let samples = decode_audio_file(&path).unwrap();

        assert_eq!(samples.len(), 32_000);
        let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((0.4..0.6).contains(&peak), "peak {}", peak);
    }

    #[test]
    fn opus_voice_notes_decode_to_16k_mono() {
        // A 1 s 440 Hz tone: Ogg Opus with 20 ms packets, and stereo WebM
        // with 120 ms packets, the largest Opus allows.
        for name in ["tone_440hz_mono.opus", "tone_440hz_stereo_120ms.webm"] {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name);

            let samples = decode_audio_file(&path).unwrap();

            // The last packet's padding isn't trimmed: up to 120 ms more.
            assert!(
                (16_000..=17_920).contains(&samples.len()),
                "{}: {} samples",
                name,
                samples.len()
            );
            let tone = &samples[1_600..14_400];
            let peak = tone.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(peak > 0.25, "{}: peak {}", name, peak);
            let crossings = tone
                .windows(2)
                .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
                .count();
            // 0.8 s of 440 Hz crosses zero about 704 times.
            assert!(
                (690..=720).contains(&crossings),
                "{}: {} zero crossings",
                name,
                crossings
            );
        }
    }

    fn resample_in_packets(mono: &[f32], rate: u32, packet: usize) -> Vec<f32> {
        let mut resampled = Resampled::new(rate).unwrap();
        for chunk in mono.chunks(packet) {
            resampled.push(chunk.iter().copied()).unwrap();
        }
        resampled.finish(0).unwrap()
    }

    fn tone(rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (i as f32 / rate as f32 * 440.0 * std::f32::consts::TAU).sin() * 0.5)
            .collect()
    }

    #[test]
    fn resampling_keeps_length_and_timing_whatever_the_packet_size() {
        for rate in [16_000, 44_100, 48_000] {
            for frames in [500, rate as usize + 337] {
                let mono = tone(rate, frames);
                let whole = resample_in_packets(&mono, rate, frames);
                let expected_len = (frames as f64 * 16_000.0 / rate as f64).ceil() as usize;
                assert_eq!(whole.len(), expected_len, "{} Hz, {} frames", rate, frames);
                for packet in [333, 4096] {
                    assert_eq!(resample_in_packets(&mono, rate, packet), whole);
                }
                // Delay trimmed: within half a sample of the 16 kHz tone.
                let reference = tone(16_000, whole.len());
                let interior = 100..whole.len().saturating_sub(100);
                let max_error = interior
                    .map(|i| (whole[i] - reference[i]).abs())
                    .fold(0.0f32, f32::max);
                assert!(max_error < 0.04, "{} Hz: error {}", rate, max_error);
            }
        }
    }

    #[test]
    fn draining_resampler_packets_preserves_every_float_and_partial_tail() {
        for rate in [8_000, 16_000, 22_050, 44_100, 48_000] {
            for frames in [1, 1023, 1024, 1025, 16_387] {
                let mono = tone(rate, frames);
                let expected = resample_in_packets(&mono, rate, frames);
                let mut resampled = Resampled::new(rate).unwrap();
                let mut actual = Vec::new();
                for packet in mono.chunks(333) {
                    resampled.push(packet.iter().copied()).unwrap();
                    actual.append(&mut resampled.output);
                }
                actual.extend(resampled.finish(actual.len()).unwrap());
                assert!(
                    actual
                        .iter()
                        .map(|s| s.to_bits())
                        .eq(expected.iter().map(|s| s.to_bits())),
                    "{rate} Hz, {frames} frames"
                );
            }
        }
    }

    #[test]
    fn watched_snapshot_cancels_mid_copy_and_decodes_only_verified_bytes() {
        use std::cell::Cell;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap().join("snapshot.wav");
        crate::audio_toolkit::save_wav_file(&path, &tone(16_000, 90_123)).unwrap();
        let hash = hash_watched_audio_file(&path, |_| Ok(())).unwrap();
        let checks = Cell::new(0);
        assert!(decode_watched_audio_file_until(
            &path,
            &hash,
            || {
                checks.set(checks.get() + 1);
                checks.get() < 3
            },
            |_| Ok(())
        )
        .unwrap()
        .is_none());
        let expected = decode_audio_file(&path).unwrap();
        let validations = Cell::new(0);
        let mut audio = decode_watched_audio_file_until(
            &path,
            &hash,
            || true,
            |_| {
                validations.set(validations.get() + 1);
                if validations.get() == 2 {
                    std::fs::write(&path, b"substituted after hashing")?;
                }
                Ok(())
            },
        )
        .unwrap()
        .unwrap();
        let mut actual = Vec::new();
        audio.read(0, audio.len(), &mut actual).unwrap();
        assert_eq!(actual, expected);
    }

    #[test]
    fn a_file_that_is_not_audio_fails_to_decode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "not audio at all").unwrap();
        assert!(decode_audio_file(&path).is_err());
    }
}
