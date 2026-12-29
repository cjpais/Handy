use crate::audio_toolkit::audio::output_device_name;
use crate::settings::SoundTheme;
use crate::settings::{self, AppSettings};
use log::{debug, error, warn};
use rodio::cpal::{traits::HostTrait, BufferSize};
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::thread;
use tauri::{AppHandle, Manager};

pub enum SoundType {
    Start,
    Stop,
}

fn resolve_sound_path(
    app: &AppHandle,
    settings: &AppSettings,
    sound_type: SoundType,
) -> Option<PathBuf> {
    let sound_file = get_sound_path(settings, sound_type);
    let base_dir = get_sound_base_dir(settings);
    match base_dir {
        tauri::path::BaseDirectory::AppData => {
            crate::portable::resolve_app_data(app, &sound_file).ok()
        }
        _ => app.path().resolve(&sound_file, base_dir).ok(),
    }
}

fn get_sound_path(settings: &AppSettings, sound_type: SoundType) -> String {
    match (settings.sound_theme, sound_type) {
        (SoundTheme::Custom, SoundType::Start) => "custom_start.wav".to_string(),
        (SoundTheme::Custom, SoundType::Stop) => "custom_stop.wav".to_string(),
        (_, SoundType::Start) => settings.sound_theme.to_start_path(),
        (_, SoundType::Stop) => settings.sound_theme.to_stop_path(),
    }
}

fn get_sound_base_dir(settings: &AppSettings) -> tauri::path::BaseDirectory {
    match settings.sound_theme {
        SoundTheme::Custom => tauri::path::BaseDirectory::AppData,
        _ => tauri::path::BaseDirectory::Resource,
    }
}

/// A sound can be prepared while capture starts. Only playback queues samples.
pub struct PreparedSound {
    output: MixerDeviceSink,
    source: Decoder<BufReader<File>>,
    volume: f32,
}

impl PreparedSound {
    pub fn play_blocking(self) {
        let player = Player::connect_new(self.output.mixer());
        player.set_volume(self.volume);
        player.append(self.source);
        player.sleep_until_end();
    }
}

/// Open the output in parallel with the wait for microphone samples.
pub fn prepare_start_sound(
    app: &AppHandle,
    settings: &AppSettings,
) -> Option<thread::JoinHandle<Option<PreparedSound>>> {
    if !settings.audio_feedback {
        return None;
    }
    let path = resolve_sound_path(app, settings, SoundType::Start)?;
    let device = settings.selected_output_device.clone();
    let volume = settings.audio_feedback_volume;
    Some(thread::spawn(move || {
        prepare_sound(&path, device, volume, true)
    }))
}

pub fn play_feedback_sound(app: &AppHandle, sound_type: SoundType) {
    let settings = settings::get_settings(app);
    if !settings.audio_feedback {
        return;
    }
    if let Some(path) = resolve_sound_path(app, &settings, sound_type) {
        thread::spawn(move || {
            play_sound_blocking(
                &path,
                settings.selected_output_device,
                settings.audio_feedback_volume,
            )
        });
    }
}

pub fn play_test_sound(app: &AppHandle, sound_type: SoundType) {
    let settings = settings::get_settings(app);
    if let Some(path) = resolve_sound_path(app, &settings, sound_type) {
        play_sound_blocking(
            &path,
            settings.selected_output_device,
            settings.audio_feedback_volume,
        );
    }
}

fn play_sound_blocking(path: &Path, device: Option<String>, volume: f32) {
    if let Some(sound) = prepare_sound(path, device, volume, false) {
        sound.play_blocking();
    }
}

fn prepare_sound(
    path: &Path,
    device: Option<String>,
    volume: f32,
    low_latency: bool,
) -> Option<PreparedSound> {
    let prepare = || -> Result<PreparedSound, Box<dyn std::error::Error>> {
        let source = Decoder::new(BufReader::new(File::open(path)?))?;
        let builder = output_builder(device.as_deref())?;
        // Keep the device default for outputs that reject fixed buffers (#2524).
        // On Linux, try a short ALSA period for the ready cue first.
        let output = if cfg!(target_os = "linux") && low_latency {
            match builder
                .with_buffer_size(BufferSize::Fixed(256))
                .open_stream()
            {
                Ok(output) => output,
                Err(err) => {
                    debug!("Short feedback buffer unavailable, using device default: {err}");
                    output_builder(device.as_deref())?
                        .with_buffer_size(BufferSize::Default)
                        .open_stream()?
                }
            }
        } else {
            builder
                .with_buffer_size(BufferSize::Default)
                .open_stream()?
        };
        Ok(PreparedSound {
            output,
            source,
            volume,
        })
    };
    prepare()
        .map_err(|e| error!("Failed to prepare sound '{}': {}", path.display(), e))
        .ok()
}

fn output_builder(
    selected_device: Option<&str>,
) -> Result<DeviceSinkBuilder, Box<dyn std::error::Error>> {
    if let Some(name) = selected_device.filter(|&name| name != "Default") {
        let host = crate::audio_toolkit::get_cpal_host();
        let device = host
            .output_devices()?
            .find(|device| output_device_name(device).as_deref() == Some(name));
        if let Some(device) = device {
            return Ok(DeviceSinkBuilder::from_device(device)?);
        }
        warn!("Device '{}' not found, using default device", name);
    }
    debug!("Using default device");
    Ok(DeviceSinkBuilder::from_default_device()?)
}
