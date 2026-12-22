// Re-export all audio components
mod decode;
mod device;
mod recording;
pub(crate) use recording::Recording;
mod sink;
mod utils;
mod visualizer;

pub use decode::decode_audio_file;
pub(crate) use decode::{
    decode_audio_file_until, decode_watched_audio_file_until, hash_watched_audio_file,
};
pub use device::{list_output_devices, output_device_name, OutputDeviceInfo};
pub(crate) use sink::PauseChunks;
pub use sink::{
    AudioFrameCallback, CaptureSink, CaptureVad, CapturedAudio, LevelCallback, VadPolicy,
};
pub(crate) use utils::write_wav;
pub use utils::{read_wav_samples, save_wav_file, verify_wav_file};
pub use visualizer::AudioVisualiser;
