//! Seekable job audio. Pending imports must reach the model at full precision;
//! only retries use the quantized history recording.
use anyhow::{ensure, Result};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::utils::wav_writer;

pub(crate) struct Recording {
    source: Source,
    len: usize,
}

enum Source {
    Float(File),
    History(hound::WavReader<BufReader<File>>),
}

impl Recording {
    pub(crate) fn decode(
        decode: impl FnOnce(&mut dyn FnMut(&[f32]) -> Result<()>) -> Result<Option<()>>,
    ) -> Result<Option<Self>> {
        let mut file = tempfile::tempfile()?;
        let mut output = BufWriter::new(&mut file);
        let mut len = 0usize;
        let complete = decode(&mut |samples| {
            len += samples.len();
            ensure!(
                len <= (u32::MAX as usize - 36) / 2,
                "Recording exceeds the WAV size limit"
            );
            for sample in samples {
                output.write_all(&sample.to_le_bytes())?;
            }
            Ok(())
        })?;
        if complete.is_none() {
            return Ok(None);
        }
        output.flush()?;
        drop(output);
        Ok(Some(Self {
            source: Source::Float(file),
            len,
        }))
    }

    pub(crate) fn open(path: impl AsRef<Path>) -> Result<Self> {
        let reader = hound::WavReader::open(path)?;
        Ok(Self {
            len: reader.len() as usize,
            source: Source::History(reader),
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn read(&mut self, start: usize, count: usize, out: &mut Vec<f32>) -> Result<()> {
        ensure!(
            start <= self.len && count <= self.len - start,
            "Invalid recording range"
        );
        out.clear();
        out.reserve(count);
        match &mut self.source {
            Source::Float(file) => {
                file.seek(SeekFrom::Start(start as u64 * 4))?;
                let mut bytes = [0; 16384];
                while out.len() < count {
                    let size = bytes.len().min((count - out.len()) * 4);
                    file.read_exact(&mut bytes[..size])?;
                    let (samples, _) = bytes[..size].as_chunks::<4>();
                    out.extend(samples.iter().copied().map(f32::from_le_bytes));
                }
            }
            Source::History(reader) => {
                let channels = reader.spec().channels as usize;
                ensure!(channels != 0, "Recording has no channels");
                reader.seek((start / channels) as u32)?;
                let mut samples = reader.samples::<i16>();
                for _ in 0..start % channels {
                    samples
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("Truncated recording"))??;
                }
                for sample in samples.take(count) {
                    out.push(sample? as f32 / i16::MAX as f32);
                }
                ensure!(out.len() == count, "Truncated recording");
            }
        }
        Ok(())
    }

    pub(crate) fn stage(
        &mut self,
        dir: &Path,
        proceed: impl Fn() -> bool,
    ) -> Result<Option<tempfile::NamedTempFile>> {
        if !proceed() {
            return Ok(None);
        }
        let mut staged = tempfile::NamedTempFile::new_in(dir)?;
        let mut writer = wav_writer(BufWriter::new(staged.as_file_mut()))?;
        let mut block = Vec::new();
        const BLOCK: usize = 32_768;
        for start in (0..self.len).step_by(BLOCK) {
            if !proceed() {
                return Ok(None);
            }
            self.read(start, BLOCK.min(self.len - start), &mut block)?;
            for sample in &block {
                writer.write_sample((sample * i16::MAX as f32) as i16)?;
            }
        }
        writer.finalize()?;
        Ok(Some(staged))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_history_matches_wav_and_retries_seek_across_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("reference.wav");
        let samples: Vec<_> = (0..100_001)
            .map(|i| (i as f32 * 0.125).sin() * 1.1)
            .collect();
        crate::audio_toolkit::save_wav_file(&reference, &samples).unwrap();
        let mut audio = Recording::decode(|emit| {
            emit(&samples)?;
            Ok(Some(()))
        })
        .unwrap()
        .unwrap();
        let calls = std::cell::Cell::new(0);
        assert!(audio
            .stage(dir.path(), || {
                calls.set(calls.get() + 1);
                calls.get() < 3
            })
            .unwrap()
            .is_none());
        assert_eq!(dir.path().read_dir().unwrap().count(), 1);
        let staged = audio.stage(dir.path(), || true).unwrap().unwrap();
        assert_eq!(
            std::fs::read(staged.path()).unwrap(),
            std::fs::read(&reference).unwrap()
        );
        let expected = crate::audio_toolkit::read_wav_samples(reference).unwrap();
        let mut retry = Recording::open(staged.path()).unwrap();
        let mut block = Vec::new();
        for range in [32_766..90_123, 0..1, 65_535..100_001] {
            retry.read(range.start, range.len(), &mut block).unwrap();
            assert_eq!(block, expected[range]);
        }
    }
}
