use crate::audio_toolkit::{
    audio::{AudioFrameCallback, LevelCallback},
    vad::{
        frames_for_duration_ms, EarshotVad, SmoothedVad, VAD_OFFLINE_HANGOVER_MS, VAD_ONSET_MS,
        VAD_PREFILL_MS, VAD_STREAMING_HANGOVER_MS,
    },
    CaptureSink, CaptureVad, SileroVad, SpeechScorer, VadPolicy, VoiceActivityDetector,
};
use crate::helpers::clamshell;
use crate::managers::transcription::StreamRouter;
use crate::notices::NoticeCode;
use crate::settings::{get_settings, write_settings, AppSettings, VadBackend};
use crate::utils;
use handy_recorder::{Channels, EndReason, ErrorKind, Recorder, RecorderConfig, StartError};
use log::{debug, error, info, trace, warn};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};

const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const SILERO_VAD_THRESHOLD: f32 = 0.3;
const EARSHOT_VAD_THRESHOLD: f32 = 0.5;

fn set_mute(mute: bool) {
    // Expected behavior:
    // - Windows: works on most systems using standard audio drivers.
    // - Linux: works on many systems (PipeWire, PulseAudio, ALSA),
    //   but some distros may lack the tools used.
    // - macOS: works on most standard setups via AppleScript.
    // If unsupported, fails silently.

    #[cfg(target_os = "windows")]
    {
        unsafe {
            use windows::Win32::{
                Media::Audio::{
                    eMultimedia, eRender, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
                    MMDeviceEnumerator,
                },
                System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
            };

            macro_rules! unwrap_or_return {
                ($expr:expr) => {
                    match $expr {
                        Ok(val) => val,
                        Err(_) => return,
                    }
                };
            }

            // Initialize the COM library for this thread.
            // If already initialized (e.g., by another library like Tauri), this does nothing.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

            let all_devices: IMMDeviceEnumerator =
                unwrap_or_return!(CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL));
            let default_device =
                unwrap_or_return!(all_devices.GetDefaultAudioEndpoint(eRender, eMultimedia));
            let volume_interface = unwrap_or_return!(
                default_device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            );

            let _ = volume_interface.SetMute(mute, std::ptr::null());
        }
    }

    #[cfg(target_os = "linux")]
    {
        use std::process::Command;

        let mute_val = if mute { "1" } else { "0" };
        let amixer_state = if mute { "mute" } else { "unmute" };

        // Try multiple backends to increase compatibility
        // 1. PipeWire (wpctl)
        if Command::new("wpctl")
            .args(["set-mute", "@DEFAULT_AUDIO_SINK@", mute_val])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return;
        }

        // 2. PulseAudio (pactl)
        if Command::new("pactl")
            .args(["set-sink-mute", "@DEFAULT_SINK@", mute_val])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return;
        }

        // 3. ALSA (amixer)
        let _ = Command::new("amixer")
            .args(["set", "Master", amixer_state])
            .output();
    }

    #[cfg(target_os = "macos")]
    {
        if !macos_output::set(mute) {
            use std::process::Command;
            debug!("Output device has no mute switch CoreAudio can set; using osascript");
            let script = format!(
                "set volume output muted {}",
                if mute { "true" } else { "false" }
            );
            let _ = Command::new("osascript").args(["-e", &script]).output();
        }
    }
}

/// The default output device's mute switch, through CoreAudio. It is the same
/// switch AppleScript's `output muted` uses, but takes well under a
/// millisecond instead of about 140 ms per osascript run.
#[cfg(target_os = "macos")]
mod macos_output {
    use std::ffi::c_void;

    #[repr(C)]
    struct PropertyAddress {
        selector: u32,
        scope: u32,
        element: u32,
    }

    const fn fourcc(code: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*code)
    }

    const SYSTEM_OBJECT: u32 = 1;
    const DEFAULT_OUTPUT_DEVICE: PropertyAddress = PropertyAddress {
        selector: fourcc(b"dOut"),
        scope: fourcc(b"glob"),
        element: 0,
    };
    const OUTPUT_MUTE: PropertyAddress = PropertyAddress {
        selector: fourcc(b"mute"),
        scope: fourcc(b"outp"),
        element: 0,
    };

    const OUTPUT_VOLUME: PropertyAddress = PropertyAddress {
        selector: fourcc(b"volm"),
        ..OUTPUT_MUTE
    };

    const VIRTUAL_MAIN_VOLUME: PropertyAddress = PropertyAddress {
        selector: fourcc(b"vmvc"),
        ..OUTPUT_VOLUME
    };

    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectGetPropertyData(
            object: u32,
            address: *const PropertyAddress,
            qualifier_size: u32,
            qualifier: *const c_void,
            data_size: *mut u32,
            data: *mut c_void,
        ) -> i32;
        fn AudioObjectSetPropertyData(
            object: u32,
            address: *const PropertyAddress,
            qualifier_size: u32,
            qualifier: *const c_void,
            data_size: u32,
            data: *const c_void,
        ) -> i32;
    }

    fn read_scalar(object: u32, address: &PropertyAddress) -> Option<u32> {
        let mut value = 0_u32;
        let mut size = 4;
        // SAFETY: all queried properties and the output buffer are four bytes.
        let status = unsafe {
            AudioObjectGetPropertyData(
                object,
                address,
                0,
                std::ptr::null(),
                &mut size,
                (&mut value as *mut u32).cast(),
            )
        };
        (status == 0).then_some(value)
    }

    fn default_output_device() -> Option<u32> {
        read_scalar(SYSTEM_OBJECT, &DEFAULT_OUTPUT_DEVICE).filter(|&id| id != 0)
    }

    pub fn get() -> Option<bool> {
        read_scalar(default_output_device()?, &OUTPUT_MUTE).map(|v| v != 0)
    }

    /// Returns false when the device has no mute switch CoreAudio can set.
    pub fn set(mute: bool) -> bool {
        let Some(device) = default_output_device() else {
            return false;
        };
        write_scalar(device, &OUTPUT_MUTE, u32::from(mute))
    }

    fn write_scalar(device: u32, address: &PropertyAddress, value: u32) -> bool {
        // SAFETY: all written properties and the input buffer are four bytes.
        let status = unsafe {
            AudioObjectSetPropertyData(
                device,
                address,
                0,
                std::ptr::null(),
                std::mem::size_of::<u32>() as u32,
                (&value as *const u32).cast(),
            )
        };
        status == 0
    }

    pub(super) enum SavedVolume {
        Scalar {
            device: u32,
            virtual_main: bool,
            value: u32,
        },
        AppleScript {
            device: u32,
            percent: u8,
        },
    }

    fn set_volume_percent(percent: u8) -> bool {
        std::process::Command::new("osascript")
            .args(["-e", &format!("set volume output volume {percent}")])
            .output()
            .is_ok_and(|output| output.status.success())
    }

    impl SavedVolume {
        pub fn duck(multiplier: f32) -> Option<Self> {
            let device = default_output_device()?;
            for (virtual_main, address) in [(false, &OUTPUT_VOLUME), (true, &VIRTUAL_MAIN_VOLUME)] {
                if let Some(value) = read_scalar(device, address) {
                    let target = (f32::from_bits(value) * multiplier).to_bits();
                    if write_scalar(device, address, target) {
                        return Some(Self::Scalar {
                            device,
                            virtual_main,
                            value,
                        });
                    }
                }
            }

            let output = std::process::Command::new("osascript")
                .args(["-e", "output volume of (get volume settings)"])
                .output()
                .ok()
                .filter(|output| output.status.success())?;
            let percent = std::str::from_utf8(&output.stdout)
                .ok()?
                .trim()
                .parse::<u8>()
                .ok()?;
            let target = (f32::from(percent) * multiplier).round() as u8;
            if default_output_device() == Some(device) && set_volume_percent(target) {
                Some(Self::AppleScript { device, percent })
            } else {
                None
            }
        }
    }

    impl Drop for SavedVolume {
        fn drop(&mut self) {
            let restored = match *self {
                Self::Scalar {
                    device,
                    virtual_main,
                    value,
                } => {
                    let address = if virtual_main {
                        &VIRTUAL_MAIN_VOLUME
                    } else {
                        &OUTPUT_VOLUME
                    };
                    write_scalar(device, address, value)
                }
                Self::AppleScript { device, percent } => {
                    default_output_device() == Some(device) && set_volume_percent(percent)
                }
            };
            if !restored {
                log::warn!("Could not restore recording output volume");
            }
        }
    }
}

/// Reads the current system output mute state, mirroring `set_mute`'s backends.
///
/// Returns `Some(true)`/`Some(false)` when the state could be determined, or
/// `None` when it couldn't (unsupported platform, missing CLI tools, or an
/// error). Callers treat `None` as "unknown" and fall back to unmuting on stop,
/// so we never strand the user's audio muted.
#[cfg(target_os = "windows")]
fn get_mute() -> Option<bool> {
    unsafe {
        use windows::Win32::{
            Media::Audio::{
                eMultimedia, eRender, Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator,
                MMDeviceEnumerator,
            },
            System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED},
        };

        // Matches set_mute: no-op if COM is already initialized on this thread.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

        let all_devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let default_device = all_devices
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()?;
        let volume_interface = default_device
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .ok()?;

        Some(volume_interface.GetMute().ok()?.as_bool())
    }
}

#[cfg(target_os = "linux")]
fn get_mute() -> Option<bool> {
    use std::process::Command;

    // 1. PipeWire (wpctl): prints "[MUTED]" in the volume line when muted.
    if let Ok(out) = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
    {
        if out.status.success() {
            return Some(String::from_utf8_lossy(&out.stdout).contains("[MUTED]"));
        }
    }

    // 2. PulseAudio (pactl): prints "Mute: yes" / "Mute: no".
    // Force LC_ALL=C so a localized system still emits the parseable English
    // "yes"/"no" instead of e.g. "ja"/"nein".
    if let Ok(out) = Command::new("pactl")
        .env("LC_ALL", "C")
        .args(["get-sink-mute", "@DEFAULT_SINK@"])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).to_lowercase();
            if s.contains("yes") {
                return Some(true);
            }
            if s.contains("no") {
                return Some(false);
            }
        }
    }

    // 3. ALSA (amixer): prints "[off]" for muted channels, "[on]" otherwise.
    // LC_ALL=C keeps the "[on]"/"[off]" tokens stable across locales.
    if let Ok(out) = Command::new("amixer")
        .env("LC_ALL", "C")
        .args(["get", "Master"])
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout);
            if s.contains("[off]") {
                return Some(true);
            }
            if s.contains("[on]") {
                return Some(false);
            }
        }
    }

    None
}

#[cfg(target_os = "macos")]
fn get_mute() -> Option<bool> {
    use std::process::Command;

    if let Some(muted) = macos_output::get() {
        return Some(muted);
    }
    let out = Command::new("osascript")
        .args(["-e", "output muted of (get volume settings)"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    match String::from_utf8_lossy(&out.stdout).trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn get_mute() -> Option<bool> {
    None
}

/// Restores the system mute state after our forced mute, given the state
/// captured just before we muted. We only ever need to unmute — and only when
/// the system was NOT already muted beforehand. If the prior state was muted,
/// we leave it muted (the user's own state). If it's unknown (`None`), we
/// default to unmuting so audio is never left stranded muted by us.
fn restore_mute(prev_muted: Option<bool>) {
    if prev_muted != Some(true) {
        set_mute(false);
    }
}

const WHISPER_SAMPLE_RATE: usize = 16000;

fn pad_short_recording(mut samples: Vec<f32>, feed: impl FnOnce(&[f32])) -> Vec<f32> {
    let captured = samples.len();
    if (1..WHISPER_SAMPLE_RATE).contains(&captured) {
        samples.resize(WHISPER_SAMPLE_RATE * 5 / 4, 0.0);
        feed(&samples[captured..]);
    }
    samples
}

/* ──────────────────────────────────────────────────────────────── */

#[derive(Clone, Debug)]
pub enum RecordingState {
    Idle,
    Recording { binding_id: String },
    Stopping,
}

#[derive(Clone, Debug)]
pub enum MicrophoneMode {
    AlwaysOn,
    OnDemand,
}

/// The output changes associated with the current recording.
#[derive(Default)]
struct RecordingOutput {
    /// Outer Option tracks whether the app applied mute. Inner Option holds the
    /// previous mute state when it was readable.
    mute: Option<Option<bool>>,
    #[cfg(target_os = "macos")]
    volume: Option<macos_output::SavedVolume>,
    media: Option<MediaToggle>,
}

impl Drop for RecordingOutput {
    fn drop(&mut self) {
        if let Some(previous) = self.mute.take() {
            restore_mute(previous);
        }
    }
}

#[cfg(target_os = "macos")]
struct MediaToggle {
    _session: mpsc::Sender<()>,
}

#[cfg(target_os = "macos")]
impl MediaToggle {
    fn begin(_app: &tauri::AppHandle) -> Self {
        static MEDIA_CONTROL: Mutex<()> = Mutex::new(());
        let (session, finished) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("recording-media".into())
            .spawn(move || {
                // Serialize pause/resume across back-to-back recordings.
                let _control = MEDIA_CONTROL
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut paused = Vec::new();
                for player in ["com.apple.Music", "com.spotify.client"] {
                    if !matches!(finished.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                        break;
                    }
                    if let Some(app) = objc2_app_kit::NSRunningApplication::runningApplicationsWithBundleIdentifier(
                        &objc2_foundation::NSString::from_str(player),
                    ).firstObject() {
                        if Self::command(player, "playing", "pause") {
                            paused.push((player, app));
                        }
                    }
                }
                // Dropping the sender signals that recording has ended.
                let _ = finished.recv();
                for (player, app) in paused {
                    if !app.isTerminated() {
                        Self::command(player, "paused", "play");
                    }
                }
            });
        if let Err(error) = worker {
            warn!("Could not start recording media worker: {error}");
        }
        Self { _session: session }
    }

    fn command(player: &str, state: &str, command: &str) -> bool {
        let script = format!(
            r#"with timeout of 2 seconds
                if application id "{player}" is running then
                    tell application id "{player}"
                        if player state is {state} then
                            {command}
                            return true
                        end if
                    end tell
                end if
            end timeout
            return false"#
        );
        match std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &script])
            .output()
        {
            Ok(output) if output.status.success() => output.stdout == b"true\n",
            Ok(output) => {
                debug!(
                    "Could not {command} {player}: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                );
                false
            }
            Err(error) => {
                debug!("Could not {command} {player}: {error}");
                false
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
struct MediaToggle {
    app: tauri::AppHandle,
    active: Arc<AtomicBool>,
    sent: Arc<AtomicBool>,
}

#[cfg(not(target_os = "macos"))]
impl MediaToggle {
    fn begin(app: &tauri::AppHandle) -> Self {
        let active = Arc::new(AtomicBool::new(true));
        let sent = Arc::new(AtomicBool::new(false));
        let active_on_main = Arc::clone(&active);
        let sent_on_main = Arc::clone(&sent);
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if active_on_main.load(Ordering::Acquire) {
                sent_on_main.store(Self::send(&handle), Ordering::Release);
            }
        });
        Self {
            app: app.clone(),
            active,
            sent,
        }
    }

    fn send(app: &tauri::AppHandle) -> bool {
        use enigo::{Direction, Key, Keyboard};
        app.try_state::<crate::input::EnigoState>()
            .and_then(|state| {
                state
                    .0
                    .lock()
                    .ok()?
                    .key(Key::MediaPlayPause, Direction::Click)
                    .ok()
            })
            .is_some()
    }
}

#[cfg(not(target_os = "macos"))]
impl Drop for MediaToggle {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        let sent = Arc::clone(&self.sent);
        let handle = self.app.clone();
        let _ = self.app.run_on_main_thread(move || {
            if sent.load(Ordering::Acquire) {
                Self::send(&handle);
            }
        });
    }
}

/// The persisted microphone preference currently in effect. Clamshell and
/// regular selections are kept distinct so losing a clamshell-only device does
/// not erase the user's normal microphone preference.
enum DesiredMicrophone {
    Default,
    Selected(String),
    Clamshell(String),
}

/// Result of resolving the persisted preference to a recorder device ID.
/// `device: None` opens the system default. The unavailable name is populated
/// only when enumeration succeeded and confirmed that the user's regular
/// selected microphone is missing.
struct MicrophoneResolution {
    device: Option<String>,
    /// The ID came from `cached_device`, so it may be stale.
    from_cache: bool,
    unavailable_selected_microphone: Option<String>,
}

/// The VAD detector. A recording borrows it for its sink and `stop` hands it
/// back; a recording whose sink is lost loses it, and the next one reloads it.
enum VadSlot {
    Unloaded,
    Idle(CaptureVad),
    /// Lent to the active recording. Keeps the frame size, so a microphone
    /// opened meanwhile still gets VAD-sized chunks.
    Lent {
        frame_samples: usize,
    },
}

/// An open microphone: the stream is running whether or not it is recording.
struct OpenMicrophone {
    recorder: Recorder<CaptureSink>,
    /// Set when this recorder fails. Its own flag, so a failure handler that
    /// runs late can't mark a replacement recorder failed.
    failed: Arc<AtomicBool>,
}

impl OpenMicrophone {
    fn needs_reopen(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
}

/// The notice for a recording that couldn't start.
pub fn recording_notice_code(error: &anyhow::Error) -> NoticeCode {
    match error
        .downcast_ref::<handy_recorder::Error>()
        .map(handy_recorder::Error::kind)
    {
        Some(ErrorKind::PermissionDenied) => NoticeCode::MicPermissionDenied,
        // A missing selected microphone falls back to the default, so this
        // means there is no input device at all.
        Some(ErrorKind::DeviceUnavailable) => NoticeCode::NoMicrophone,
        _ => NoticeCode::RecordingFailed,
    }
}

/* ──────────────────────────────────────────────────────────────── */

/// A fresh detector for `backend`, without Handy's smoothing: what a
/// recording's VAD wraps, and what scores audio for long-form chunking, so
/// every path uses the selected backend.
pub fn create_detector(
    backend: VadBackend,
    app_handle: &tauri::AppHandle,
) -> Result<Box<dyn SpeechScorer>, anyhow::Error> {
    Ok(match backend {
        VadBackend::Silero => {
            let vad_path = app_handle
                .path()
                .resolve(
                    "resources/models/silero-vad-v6.2-F32.gguf",
                    tauri::path::BaseDirectory::Resource,
                )
                .map_err(|e| anyhow::anyhow!("Failed to resolve VAD path: {e}"))?;
            Box::new(
                SileroVad::new(vad_path, SILERO_VAD_THRESHOLD)
                    .map_err(|e| anyhow::anyhow!("Failed to create SileroVad: {e}"))?,
            )
        }
        VadBackend::Earshot => Box::new(
            EarshotVad::new(EARSHOT_VAD_THRESHOLD)
                .map_err(|e| anyhow::anyhow!("Failed to create EarshotVad: {e}"))?,
        ),
    })
}

/// A detector for `backend` with a recording's smoothing (pre-roll, onset,
/// offline hangover): what keeps speech in a recording, and what cuts the
/// silence out of other audio the same way.
pub fn create_smoothed_detector(
    backend: VadBackend,
    app_handle: &tauri::AppHandle,
) -> Result<SmoothedVad, anyhow::Error> {
    let detector: Box<dyn VoiceActivityDetector> = create_detector(backend, app_handle)?;

    // Earshot uses 16 ms frames while Silero uses 32 ms. Convert the existing
    // time-based capture profile to each detector's frame size so selecting a
    // backend does not shorten pre-roll, onset, or post-speech audio.
    let frame_samples = detector.frame_samples();
    Ok(SmoothedVad::new(
        detector,
        frames_for_duration_ms(VAD_PREFILL_MS, frame_samples),
        frames_for_duration_ms(VAD_OFFLINE_HANGOVER_MS, frame_samples),
        frames_for_duration_ms(VAD_ONSET_MS, frame_samples),
    ))
}

fn create_capture_vad(
    backend: VadBackend,
    app_handle: &tauri::AppHandle,
) -> Result<CaptureVad, anyhow::Error> {
    let smoothed_vad = create_smoothed_detector(backend, app_handle)?;
    let frame_samples = smoothed_vad.frame_samples();
    let offline_hangover_frames = frames_for_duration_ms(VAD_OFFLINE_HANGOVER_MS, frame_samples);
    let streaming_hangover_frames =
        frames_for_duration_ms(VAD_STREAMING_HANGOVER_MS, frame_samples);

    info!(
        "Initialized {:?} VAD backend ({} samples/frame)",
        backend, frame_samples
    );

    Ok(CaptureVad::new(
        Box::new(smoothed_vad),
        offline_hangover_frames,
        streaming_hangover_frames,
    ))
}

/// 16 kHz mono in VAD-frame chunks, from `device` (`None`: the system
/// default). `channel` picks one zero-based input channel; `None` averages
/// them all.
fn microphone_config(
    device: Option<String>,
    channel: Option<u16>,
    take_headset: bool,
    frames_per_chunk: usize,
) -> RecorderConfig {
    RecorderConfig {
        device,
        channels: channel.map_or(Channels::MixToMono, Channels::Only),
        frames_per_chunk: Some(frames_per_chunk),
        take_headset,
        ..RecorderConfig::speech()
    }
}

fn open_microphone(config: RecorderConfig) -> Result<OpenMicrophone, handy_recorder::Error> {
    let failed = Arc::new(AtomicBool::new(false));
    let recorder = Recorder::open_with_failure_handler(config, {
        let failed = Arc::clone(&failed);
        // handy-recorder logs the failure. The stream is rebuilt on the next
        // start; a recording in progress keeps the audio captured before it.
        move |_| failed.store(true, Ordering::Release)
    })?;
    Ok(OpenMicrophone { recorder, failed })
}

/// Opens with the selected channel, or averages all channels if the device
/// doesn't have it (a different microphone than the one it was chosen on).
fn open_microphone_on_channel(
    device: Option<String>,
    channel: Option<u16>,
    take_headset: bool,
    frames_per_chunk: usize,
) -> Result<OpenMicrophone, handy_recorder::Error> {
    match open_microphone(microphone_config(
        device.clone(),
        channel,
        take_headset,
        frames_per_chunk,
    )) {
        Err(error) if error.kind() == ErrorKind::InvalidChannel => {
            warn!("{error}; averaging all input channels instead");
            open_microphone(microphone_config(
                device,
                None,
                take_headset,
                frames_per_chunk,
            ))
        }
        result => result,
    }
}

/* ──────────────────────────────────────────────────────────────── */

/// One recording session's first-sample notification. Waiting on this never
/// blocks the shortcut coordinator: callers hand it to a dedicated worker.
pub struct RecordingReadiness {
    receiver: mpsc::Receiver<()>,
    generation: u64,
    started: Instant,
    warm_stream: bool,
}

impl RecordingReadiness {
    pub fn wait(self) -> bool {
        let ready = self.receiver.recv().is_ok();
        if ready {
            crate::dictation_perf::record(
                if self.warm_stream {
                    "mic_ready_warm"
                } else {
                    "mic_ready_cold"
                },
                self.started.elapsed(),
            );
        }
        debug!(
            "Microphone {} readiness after {:?}: ready={ready}",
            if self.warm_stream { "warm" } else { "cold" },
            self.started.elapsed()
        );
        ready
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[derive(Clone)]
pub struct AudioRecordingManager {
    /// Never assign through this directly — route every write through
    /// `set_state()`, which keeps `recording_active` in sync.
    state: Arc<Mutex<RecordingState>>,
    mode: Arc<Mutex<MicrophoneMode>>,
    app_handle: tauri::AppHandle,

    recorder: Arc<Mutex<Option<OpenMicrophone>>>,
    vad: Arc<Mutex<VadSlot>>,
    /// Zero-based input channel to record, or `None` to average them all.
    /// Held here rather than read from settings, which are persisted only
    /// after a channel change reopens successfully.
    selected_channel: Arc<Mutex<Option<u16>>>,
    /// Hold a Bluetooth headset on this Mac while recording. Held here for
    /// the same reason as `selected_channel`.
    airpods_mode: Arc<AtomicBool>,
    /// Spectrum levels for the overlay.
    on_levels: LevelCallback,
    /// VAD-passed frames for live streaming, via a shared `StreamRouter`
    /// (captured directly, not via Tauri state — see its docs).
    on_audio: AudioFrameCallback,
    is_open: Arc<Mutex<bool>>,
    is_recording: Arc<Mutex<bool>>,
    recording_output: Arc<Mutex<RecordingOutput>>,
    close_generation: Arc<AtomicU64>,
    cancel_generation: Arc<AtomicU64>,
    /// Lock-free mirror of "is the state in {Recording, Stopping}",
    /// maintained by `set_state()`. The hot-path `is_recording()` reads THIS
    /// instead of the std `state` mutex, so a UI poll can no longer deadlock
    /// the main/webview thread when a worker holds `state` across a slow
    /// CoreAudio open/close.
    recording_active: Arc<AtomicBool>,
    /// Invalidates asynchronous first-sample UI/chime work when a recording is
    /// stopped or cancelled. This prevents a slow device from producing a late
    /// "ready" indication for a session the user already ended.
    capture_generation: Arc<AtomicU64>,
    /// Resolution of a *named* microphone (selected or clamshell) to its
    /// recorder device ID, cached so on-demand recording starts skip an extra
    /// device enumeration. Keyed by the resolved name, so a settings change
    /// misses naturally; cleared when an open fails (device unplugged) so the
    /// retry re-enumerates. The system-default case is never cached — the
    /// recorder resolves the current default itself.
    cached_device: Arc<Mutex<Option<(String, String)>>>,
    /// The last recording was all-zero samples, not just audio without speech.
    last_input_silent: Arc<AtomicBool>,
}

impl AudioRecordingManager {
    /* ---------- construction ------------------------------------------------ */

    pub fn new(
        app: &tauri::AppHandle,
        stream_router: Arc<StreamRouter>,
    ) -> Result<Self, anyhow::Error> {
        let settings = get_settings(app);
        let mode = if settings.always_on_microphone {
            MicrophoneMode::AlwaysOn
        } else {
            MicrophoneMode::OnDemand
        };

        let on_levels: LevelCallback = {
            let app_handle = app.clone();
            Arc::new(move |levels| utils::emit_levels(&app_handle, &levels))
        };
        let on_audio: AudioFrameCallback = Arc::new(move |frame| stream_router.feed(frame));

        let manager = Self {
            state: Arc::new(Mutex::new(RecordingState::Idle)),
            mode: Arc::new(Mutex::new(mode.clone())),
            app_handle: app.clone(),

            recorder: Arc::new(Mutex::new(None)),
            vad: Arc::new(Mutex::new(VadSlot::Unloaded)),
            selected_channel: Arc::new(Mutex::new(settings.selected_channel)),
            airpods_mode: Arc::new(AtomicBool::new(settings.airpods_mode)),
            on_levels,
            on_audio,
            is_open: Arc::new(Mutex::new(false)),
            is_recording: Arc::new(Mutex::new(false)),
            recording_output: Arc::new(Mutex::new(RecordingOutput::default())),
            close_generation: Arc::new(AtomicU64::new(0)),
            cancel_generation: Arc::new(AtomicU64::new(0)),
            recording_active: Arc::new(AtomicBool::new(false)),
            capture_generation: Arc::new(AtomicU64::new(0)),
            cached_device: Arc::new(Mutex::new(None)),
            last_input_silent: Arc::new(AtomicBool::new(false)),
        };

        // Always-on?  Open immediately.
        if matches!(mode, MicrophoneMode::AlwaysOn) {
            manager.start_microphone_stream()?;
        }

        Ok(manager)
    }

    /* ---------- helper methods --------------------------------------------- */

    /// The persisted microphone preference currently in effect. Only runs the
    /// clamshell probe (an `ioreg` subprocess, ~10-20ms) when a clamshell
    /// microphone is actually configured.
    fn desired_microphone(&self, settings: &AppSettings) -> DesiredMicrophone {
        if let Some(clamshell_microphone) = &settings.clamshell_microphone {
            let clamshell_started = Instant::now();
            let is_clamshell = clamshell::is_clamshell().unwrap_or(false);
            debug!(
                "device resolve: clamshell_check={:?} (clamshell={})",
                clamshell_started.elapsed(),
                is_clamshell
            );
            if is_clamshell {
                return DesiredMicrophone::Clamshell(clamshell_microphone.clone());
            }
        }
        match &settings.selected_microphone {
            Some(name) => DesiredMicrophone::Selected(name.clone()),
            None => DesiredMicrophone::Default,
        }
    }

    pub fn invalidate_device_cache(&self) {
        *self.cached_device.lock().unwrap() = None;
    }

    fn resolve_microphone_device(&self, settings: &AppSettings) -> MicrophoneResolution {
        let desired = self.desired_microphone(settings);
        let (device_name, selected_microphone) = match desired {
            DesiredMicrophone::Default => {
                debug!("device resolve: no mic configured -> system default");
                return MicrophoneResolution {
                    device: None,
                    from_cache: false,
                    unavailable_selected_microphone: None,
                };
            }
            DesiredMicrophone::Selected(name) => (name.clone(), Some(name)),
            DesiredMicrophone::Clamshell(name) => (name, None),
        };

        // Cache hit: skip the enumeration. A stale ID (device unplugged)
        // fails at open, where the caller invalidates and retries fresh.
        if let Some((cached_name, id)) = self.cached_device.lock().unwrap().as_ref() {
            if *cached_name == device_name {
                debug!("device resolve: cache hit for '{}'", device_name);
                return MicrophoneResolution {
                    device: Some(id.clone()),
                    from_cache: true,
                    unavailable_selected_microphone: None,
                };
            }
        }

        // Only report a selected microphone as unavailable when enumeration
        // itself succeeded. A backend enumeration error may be transient and
        // must not erase the user's persisted preference.
        let enumerate_started = Instant::now();
        let (device, enumeration_succeeded) = match handy_recorder::list_input_devices() {
            Ok(devices) => (
                devices
                    .into_iter()
                    .find(|d| d.name == device_name)
                    .map(|d| d.id),
                true,
            ),
            Err(e) => {
                debug!("Failed to list devices, using default: {}", e);
                (None, false)
            }
        };
        debug!(
            "device resolve: enumerate={:?} (found={})",
            enumerate_started.elapsed(),
            device.is_some()
        );
        if let Some(id) = &device {
            *self.cached_device.lock().unwrap() = Some((device_name, id.clone()));
        }

        let unavailable_selected_microphone = if enumeration_succeeded && device.is_none() {
            selected_microphone
        } else {
            None
        };
        MicrophoneResolution {
            device,
            from_cache: false,
            unavailable_selected_microphone,
        }
    }

    /// Keep persisted settings and the UI aligned with a successful runtime
    /// fallback. Re-read first so recovery cannot clear a microphone the user
    /// selected concurrently while the stream was being rebuilt.
    fn persist_default_microphone_after_fallback(&self, unavailable_name: &str) {
        let mut settings = get_settings(&self.app_handle);
        if settings.selected_microphone.as_deref() != Some(unavailable_name) {
            return;
        }

        settings.selected_microphone = None;
        write_settings(&self.app_handle, settings);
        let _ = self.app_handle.emit(
            "settings-changed",
            serde_json::json!({
                "setting": "selected_microphone",
                "value": "Default"
            }),
        );
        crate::events::publish_settings_changed(&self.app_handle);
    }

    fn schedule_lazy_close(&self) {
        let gen = self.close_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let app = self.app_handle.clone();
        std::thread::spawn(move || {
            std::thread::sleep(STREAM_IDLE_TIMEOUT);
            let rm = app.state::<Arc<AudioRecordingManager>>();
            // Hold state lock across the check AND close to serialize against
            // try_start_recording, preventing a race where the stream is closed
            // under an active recording.
            let state = rm.state.lock().unwrap();
            if rm.close_generation.load(Ordering::SeqCst) == gen
                && matches!(*state, RecordingState::Idle)
            {
                // stop_microphone_stream does not acquire the state lock,
                // so holding it here is safe (no deadlock).
                info!(
                    "Closing idle microphone stream after {:?}",
                    STREAM_IDLE_TIMEOUT
                );
                rm.stop_microphone_stream();
            }
        });
    }

    /* ---------- VAD --------------------------------------------------------- */

    pub fn preload_vad(&self) -> Result<(), anyhow::Error> {
        let mut vad = self.vad.lock().unwrap();
        if matches!(*vad, VadSlot::Unloaded) {
            let started = Instant::now();
            let settings = get_settings(&self.app_handle);
            *vad = VadSlot::Idle(create_capture_vad(settings.vad_backend, &self.app_handle)?);
            debug!("Cold capture VAD initialized in {:?}", started.elapsed());
        }
        Ok(())
    }

    /// Samples per VAD frame: the chunk size the microphone is opened with.
    fn vad_frame_samples(&self) -> Result<usize, anyhow::Error> {
        self.preload_vad()?;
        match &*self.vad.lock().unwrap() {
            VadSlot::Idle(vad) => Ok(vad.frame_samples()),
            VadSlot::Lent { frame_samples } => Ok(*frame_samples),
            VadSlot::Unloaded => unreachable!("preload_vad just loaded it"),
        }
    }

    /// Lends the detector to a recording.
    /// Lends the detector to a new recording. Called only while idle.
    fn lend_vad(&self) -> Result<CaptureVad, anyhow::Error> {
        {
            let mut slot = self.vad.lock().unwrap();
            // No recording is active, so a lent detector went with a lost sink.
            if matches!(*slot, VadSlot::Lent { .. }) {
                warn!("The last recording did not return its VAD detector; reloading it");
                *slot = VadSlot::Unloaded;
            }
        }
        self.preload_vad()?;
        let mut slot = self.vad.lock().unwrap();
        match std::mem::replace(&mut *slot, VadSlot::Unloaded) {
            VadSlot::Idle(vad) => {
                *slot = VadSlot::Lent {
                    frame_samples: vad.frame_samples(),
                };
                Ok(vad)
            }
            other => {
                *slot = other;
                Err(anyhow::anyhow!("VAD is not available"))
            }
        }
    }

    fn return_vad(&self, vad: CaptureVad) {
        *self.vad.lock().unwrap() = VadSlot::Idle(vad);
    }

    /* ---------- microphone life-cycle -------------------------------------- */

    /// Mute after the start chime, provided the same recording is still active.
    pub fn apply_mute(&self, generation: u64) {
        if !get_settings(&self.app_handle).mute_while_recording {
            return;
        }
        let is_open = self.is_open.lock().unwrap();
        let mut output = self.recording_output.lock().unwrap();
        if *is_open && self.is_recording_readiness_current(generation) && output.mute.is_none() {
            output.mute = Some(get_mute());
            set_mute(true);
        }
    }

    fn prepare_recording_output(&self, generation: u64, settings: &AppSettings) {
        if settings.pause_media_while_recording {
            self.recording_output.lock().unwrap().media =
                Some(MediaToggle::begin(&self.app_handle));
        }
        #[cfg(target_os = "macos")]
        if settings.audio_ducking_enabled && !settings.mute_while_recording {
            let output = Arc::clone(&self.recording_output);
            let capture_generation = Arc::clone(&self.capture_generation);
            let multiplier = settings.audio_ducking_level;
            std::thread::spawn(move || {
                let mut output = output.lock().unwrap();
                if capture_generation.load(Ordering::Acquire) == generation {
                    output.volume = macos_output::SavedVolume::duck(multiplier);
                }
            });
        }
        #[cfg(not(target_os = "macos"))]
        let _ = generation;
    }

    pub fn finish_recording_output_on_exit(&self) {
        let _state = self.state.lock().unwrap();
        self.invalidate_recording_readiness();
        self.restore_recording_output();
    }

    pub fn restore_recording_output(&self) {
        *self.recording_output.lock().unwrap() = RecordingOutput::default();
    }

    pub fn start_microphone_stream(&self) -> Result<(), anyhow::Error> {
        self.ensure_microphone_stream().map(|_| ())
    }

    /// Returns whether an existing healthy stream was reused.
    fn ensure_microphone_stream(&self) -> Result<bool, anyhow::Error> {
        let mut open_flag = self.is_open.lock().unwrap();
        if *open_flag {
            // `is_open` only records that we opened a stream, not that it is
            // still running. If the recorder has since failed (mic unplugged,
            // stalled, permission revoked), rebuild it before the next
            // recording instead of handing the caller a failed recorder.
            let needs_reopen = self
                .recorder
                .lock()
                .unwrap()
                .as_ref()
                .is_none_or(OpenMicrophone::needs_reopen);

            if !needs_reopen {
                // trace, not debug: with the aliveness check in
                // try_start_recording this now fires on every keypress in
                // always-on mode.
                trace!("Microphone stream already active");
                return Ok(true);
            }

            warn!("Microphone stream failed; reopening");

            // Torn down inline rather than via stop_microphone_stream(), which
            // takes the `is_open` lock we are already holding.
            self.restore_recording_output();
            let failed = self.recorder.lock().unwrap().take();
            if let Some(microphone) = failed {
                self.close_microphone(microphone);
            }
            *open_flag = false;
            self.invalidate_device_cache();
            // Fall through to the same fresh resolution and fallback path used
            // when an on-demand stream opens after its device was unplugged.
        }

        let start_time = Instant::now();

        self.restore_recording_output();

        // Get the selected device from settings, considering clamshell mode.
        // No pre-flight enumeration here: when nothing is configured the
        // recorder resolves the system default itself, and a machine with no
        // input devices at all fails inside open() with `DeviceUnavailable`.
        let settings = get_settings(&self.app_handle);
        let resolve_started = Instant::now();
        let mut resolution = self.resolve_microphone_device(&settings);
        let resolve_elapsed = resolve_started.elapsed();

        // Ensure VAD is loaded if it wasn't for whatever reason; its frame
        // size is the chunk size.
        let vad_started = Instant::now();
        let frames_per_chunk = self.vad_frame_samples()?;
        let vad_elapsed = vad_started.elapsed();

        let channel = *self.selected_channel.lock().unwrap();
        let take_headset = self.airpods_mode.load(Ordering::Acquire);
        let open_started = Instant::now();
        let microphone = match open_microphone_on_channel(
            resolution.device.clone(),
            channel,
            take_headset,
            frames_per_chunk,
        ) {
            Err(first_err) if resolution.from_cache => {
                // The cached device ID may have gone stale (unplugged).
                // Re-resolve from a fresh enumeration and retry once before
                // surfacing the error.
                warn!("Recorder open failed ({first_err}); re-resolving device and retrying once");
                self.invalidate_device_cache();
                resolution = self.resolve_microphone_device(&settings);
                open_microphone_on_channel(
                    resolution.device.clone(),
                    channel,
                    take_headset,
                    frames_per_chunk,
                )
            }
            result => result,
        }?;
        debug!(
            "mic stream breakdown: device_resolve={:?} vad_ensure={:?} open={:?}",
            resolve_elapsed,
            vad_elapsed,
            open_started.elapsed()
        );
        *self.recorder.lock().unwrap() = Some(microphone);

        *open_flag = true;
        if let Some(unavailable_name) = resolution.unavailable_selected_microphone {
            // Do this only after the default stream opened successfully. A
            // failed fallback must not erase the user's microphone preference.
            self.persist_default_microphone_after_fallback(&unavailable_name);
        }
        // The stream is running, but the device may not be delivering audio
        // yet (Bluetooth can take seconds); a recording's readiness waits for
        // its first chunk.
        info!(
            "Microphone stream initialized in {:?}",
            start_time.elapsed()
        );
        Ok(false)
    }

    pub fn stop_microphone_stream(&self) {
        let mut open_flag = self.is_open.lock().unwrap();
        if !*open_flag {
            return;
        }

        self.restore_recording_output();

        let microphone = self.recorder.lock().unwrap().take();
        if let Some(microphone) = microphone {
            self.close_microphone(microphone);
        }

        *open_flag = false;
        debug!("Microphone stream stopped");
    }

    /// Closes a microphone, first discarding any recording on it (its
    /// detector comes back).
    fn close_microphone(&self, microphone: OpenMicrophone) {
        let mut is_recording = self.is_recording.lock().unwrap();
        if *is_recording {
            let _ = self.collect_recording(&microphone);
            *is_recording = false;
        }
        if let Err(e) = microphone.recorder.close() {
            warn!("Closing the microphone failed: {e}");
        }
    }

    /// Stops the recording on `microphone`, returning its audio and taking
    /// back the detector it borrowed.
    fn collect_recording(&self, microphone: &OpenMicrophone) -> Vec<f32> {
        match microphone.recorder.stop() {
            Ok(stopped) => {
                match &stopped.end_reason {
                    EndReason::StopCalled => {}
                    EndReason::RecorderFailed(error) => {
                        microphone.failed.store(true, Ordering::Release);
                        warn!("Recording cut short by a microphone failure; keeping the audio before it: {error}");
                    }
                    EndReason::SinkPanicked(message) => {
                        error!("Recording cut short; audio processing panicked: {message}");
                    }
                }
                if stopped.dropped_frames > 0 {
                    warn!(
                        "Recording completed after dropping {} microphone frames",
                        stopped.dropped_frames
                    );
                }
                let captured = stopped.sink.finish();
                self.return_vad(captured.vad);
                self.last_input_silent
                    .store(captured.input_silent, Ordering::Release);
                captured.samples
            }
            Err(e) => {
                // The recording and its detector are lost with the sink.
                error!("Failed to stop recording: {e}");
                self.last_input_silent.store(false, Ordering::Release);
                if e.kind() != ErrorKind::NotRecording {
                    microphone.failed.store(true, Ordering::Release);
                }
                *self.vad.lock().unwrap() = VadSlot::Unloaded;
                Vec::new()
            }
        }
    }

    /* ---------- mode switching --------------------------------------------- */

    pub fn update_mode(&self, new_mode: MicrophoneMode) -> Result<(), anyhow::Error> {
        let state = self.state.lock().unwrap();
        let mut mode = self.mode.lock().unwrap();

        match (&*mode, &new_mode) {
            (MicrophoneMode::AlwaysOn, MicrophoneMode::OnDemand) => {
                if matches!(*state, RecordingState::Idle) {
                    self.close_generation.fetch_add(1, Ordering::SeqCst);
                    self.stop_microphone_stream();
                }
            }
            (MicrophoneMode::OnDemand, MicrophoneMode::AlwaysOn) => {
                self.start_microphone_stream()?;
                self.close_generation.fetch_add(1, Ordering::SeqCst);
            }
            _ => {}
        }

        *mode = new_mode;
        Ok(())
    }

    /* ---------- recording --------------------------------------------------- */

    /// The one place `state` is written. Derives `recording_active` (the
    /// lock-free mirror read by `is_recording()`) from the new value itself,
    /// so the two can never drift: a new `RecordingState` variant only needs
    /// its active-set membership decided here, once.
    fn set_state(&self, guard: &mut RecordingState, new_state: RecordingState) {
        *guard = new_state;
        self.recording_active.store(
            matches!(
                *guard,
                RecordingState::Recording { .. } | RecordingState::Stopping
            ),
            Ordering::SeqCst,
        );
    }

    pub(crate) fn try_start_recording(
        &self,
        binding_id: &str,
        vad_policy: VadPolicy,
        pause_chunks: Option<crate::audio_toolkit::audio::PauseChunks>,
    ) -> Result<RecordingReadiness, anyhow::Error> {
        let started = Instant::now();
        let mut state = self.state.lock().unwrap();
        if !matches!(*state, RecordingState::Idle) {
            return Err(anyhow::anyhow!("Already recording"));
        }

        let result = self.start_recording_while_idle(
            &mut state,
            binding_id,
            vad_policy,
            pause_chunks,
            started,
        );
        if result.is_err() && matches!(*self.mode.lock().unwrap(), MicrophoneMode::OnDemand) {
            // A rejected start never reaches stop_recording to close the device.
            self.close_generation.fetch_add(1, Ordering::SeqCst);
            self.stop_microphone_stream();
        }
        result
    }

    fn start_recording_while_idle(
        &self,
        state: &mut RecordingState,
        binding_id: &str,
        vad_policy: VadPolicy,
        pause_chunks: Option<crate::audio_toolkit::audio::PauseChunks>,
        started: Instant,
    ) -> Result<RecordingReadiness, anyhow::Error> {
        // A recorder can fail just before this start, ahead of its failure
        // handler; the start then reports it. Reopen and try once more.
        let mut reopened = false;
        loop {
            // Opens the stream in on-demand mode. In always-on mode the stream
            // is normally already open and this is a cheap aliveness check —
            // but if the recorder failed (device disconnect), it rebuilds the
            // stream instead of leaving every subsequent start wedged.
            let warm_stream = self.ensure_microphone_stream()?;

            let (ready_tx, receiver) = mpsc::channel();
            let sink = CaptureSink::new(
                self.lend_vad()?,
                vad_policy,
                Arc::clone(&self.on_levels),
                Arc::clone(&self.on_audio),
                ready_tx,
            )
            .with_pause_chunks(pause_chunks.clone());

            let recorder = self.recorder.lock().unwrap();
            let Some(microphone) = recorder.as_ref() else {
                self.return_vad(sink.into_vad());
                return Err(anyhow::anyhow!("Recorder not available"));
            };
            match microphone.recorder.start(sink) {
                Ok(()) => {
                    self.close_generation.fetch_add(1, Ordering::SeqCst);
                    let generation = self.capture_generation.fetch_add(1, Ordering::AcqRel) + 1;
                    *self.is_recording.lock().unwrap() = true;
                    self.set_state(
                        state,
                        RecordingState::Recording {
                            binding_id: binding_id.to_string(),
                        },
                    );
                    self.prepare_recording_output(generation, &get_settings(&self.app_handle));
                    debug!("Recording requested for binding {binding_id}");
                    return Ok(RecordingReadiness {
                        receiver,
                        generation,
                        started,
                        warm_stream,
                    });
                }
                Err(StartError { error, sink }) => {
                    self.return_vad(sink.into_vad());
                    if reopened || error.kind() == ErrorKind::AlreadyRecording {
                        return Err(anyhow::Error::new(error).context("Failed to start recorder"));
                    }
                    warn!("Microphone failed before this recording ({error}); reopening");
                    microphone.failed.store(true, Ordering::Release);
                    reopened = true;
                }
            }
        }
    }

    /// Replace the VAD implementation while idle. If the microphone stream is
    /// currently warm (always-on or lazy-close mode), reopen it with the new
    /// detector's chunk size before reporting success. A failed reopen restores
    /// the previous detector so the persisted setting can remain unchanged.
    pub fn update_vad_backend(&self, backend: VadBackend) -> Result<(), anyhow::Error> {
        let state = self.state.lock().unwrap();
        if !matches!(*state, RecordingState::Idle) {
            return Err(anyhow::anyhow!(
                "Cannot change the VAD backend while recording"
            ));
        }

        let replacement = create_capture_vad(backend, &self.app_handle)?;
        let was_open = *self.is_open.lock().unwrap();

        if was_open {
            self.stop_microphone_stream();
        }

        let previous =
            std::mem::replace(&mut *self.vad.lock().unwrap(), VadSlot::Idle(replacement));
        if was_open {
            if let Err(change_error) = self.start_microphone_stream() {
                *self.vad.lock().unwrap() = previous;

                if let Err(rollback_error) = self.start_microphone_stream() {
                    error!(
                        "Failed to restore microphone stream after VAD backend change failed: {rollback_error}"
                    );
                }
                return Err(anyhow::anyhow!(
                    "Failed to reopen microphone with {:?} VAD: {change_error}",
                    backend
                ));
            }
        }

        info!("VAD backend changed to {:?}", backend);
        drop(state);
        Ok(())
    }

    pub fn update_selected_device(&self) -> Result<(), anyhow::Error> {
        // Keep a pending on-demand close valid across the device reopen.
        let _state = self.state.lock().unwrap();
        self.invalidate_device_cache();
        let was_open = *self.is_open.lock().unwrap();
        if was_open {
            self.stop_microphone_stream();
            self.start_microphone_stream()?;
        }
        Ok(())
    }

    pub fn update_selected_channel(
        &self,
        selected_channel: Option<u16>,
    ) -> Result<(), anyhow::Error> {
        // Serialize against recording start/stop. Restarting an active capture
        // would discard its samples and leave the manager's recording state out
        // of sync with the new recorder.
        let state = self.state.lock().unwrap();
        if !matches!(*state, RecordingState::Idle) {
            return Err(anyhow::anyhow!(
                "Cannot change the input channel while recording"
            ));
        }

        let was_open = *self.is_open.lock().unwrap();
        if was_open {
            self.stop_microphone_stream();
        }
        let previous_channel = std::mem::replace(
            &mut *self.selected_channel.lock().unwrap(),
            selected_channel,
        );
        if was_open {
            if let Err(error) = self.start_microphone_stream() {
                *self.selected_channel.lock().unwrap() = previous_channel;
                return Err(error);
            }
        }
        drop(state);
        Ok(())
    }

    /// Takes effect on the next open, so a warm stream is reopened.
    pub fn update_airpods_mode(&self, enabled: bool) -> Result<(), anyhow::Error> {
        let state = self.state.lock().unwrap();
        if !matches!(*state, RecordingState::Idle) {
            return Err(anyhow::anyhow!(
                "Cannot change AirPods mode while recording"
            ));
        }

        let was_open = *self.is_open.lock().unwrap();
        if was_open {
            self.stop_microphone_stream();
        }
        let previous = self.airpods_mode.swap(enabled, Ordering::AcqRel);
        if was_open {
            if let Err(error) = self.start_microphone_stream() {
                self.airpods_mode.store(previous, Ordering::Release);
                return Err(error);
            }
        }
        drop(state);
        Ok(())
    }

    /// Invalidate pending first-sample UI and audio-feedback work immediately.
    /// Called at the beginning of stop, before the slower capture drain starts.
    pub fn invalidate_recording_readiness(&self) {
        self.capture_generation.fetch_add(1, Ordering::AcqRel);
    }

    pub fn is_recording_readiness_current(&self, generation: u64) -> bool {
        self.capture_generation.load(Ordering::Acquire) == generation
    }

    pub fn cancel_generation(&self) -> u64 {
        self.cancel_generation.load(Ordering::Acquire)
    }

    /// Whether the last stopped recording's device sent only digital silence.
    pub fn last_input_silent(&self) -> bool {
        self.last_input_silent.load(Ordering::Acquire)
    }

    pub fn was_cancelled_since(&self, generation: u64) -> bool {
        self.cancel_generation.load(Ordering::Acquire) != generation
    }

    pub fn stop_recording(&self, binding_id: &str, cancel_generation: u64) -> Option<Vec<f32>> {
        self.invalidate_recording_readiness();
        let mut state = self.state.lock().unwrap();

        match *state {
            RecordingState::Recording {
                binding_id: ref active,
            } if active == binding_id => {
                self.restore_recording_output();
                self.set_state(&mut state, RecordingState::Stopping);
                drop(state);

                // Optionally keep recording for a bit longer to capture trailing audio.
                // This is only the explicit user setting; streaming VAD must not add
                // hidden post-release capture time.
                let settings = get_settings(&self.app_handle);
                let buffer_ms = settings.extra_recording_buffer_ms;
                if buffer_ms > 0 {
                    debug!(
                        "Extra recording buffer: sleeping {}ms before stopping",
                        buffer_ms
                    );
                    let started = Instant::now();
                    let buffer = Duration::from_millis(buffer_ms);
                    while started.elapsed() < buffer {
                        if self.was_cancelled_since(cancel_generation) {
                            debug!("Recording stop cancelled during extra buffer");
                            break;
                        }
                        let remaining = buffer.saturating_sub(started.elapsed());
                        std::thread::sleep(remaining.min(Duration::from_millis(25)));
                    }
                }

                let samples = match self.recorder.lock().unwrap().as_ref() {
                    Some(microphone) => self.collect_recording(microphone),
                    None => {
                        error!("Recorder not available");
                        self.last_input_silent.store(false, Ordering::Release);
                        Vec::new()
                    }
                };

                let samples = pad_short_recording(samples, |tail| (self.on_audio)(tail));
                let mut state = self.state.lock().unwrap();
                self.finish_recording(&mut state);
                drop(state);

                if self.was_cancelled_since(cancel_generation) {
                    debug!("Recording stop cancelled; discarding captured samples");
                    return None;
                }

                Some(samples)
            }
            _ => None,
        }
    }

    /// Complete the mic close or arm its bounded reuse before admitting a new
    /// recording. A failed warm stream is closed immediately.
    fn finish_recording(&self, state: &mut RecordingState) {
        *self.is_recording.lock().unwrap() = false;
        if matches!(*self.mode.lock().unwrap(), MicrophoneMode::OnDemand) {
            let keep_warm = get_settings(&self.app_handle).lazy_stream_close
                && self
                    .recorder
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|mic| !mic.needs_reopen());
            if keep_warm {
                self.schedule_lazy_close();
                debug!("Microphone retained for bounded reuse");
            } else {
                let close_started = Instant::now();
                self.stop_microphone_stream();
                debug!(
                    "Microphone closed after recording in {:?}",
                    close_started.elapsed()
                );
            }
        }
        self.set_state(state, RecordingState::Idle);
    }

    pub fn is_recording(&self) -> bool {
        // Lock-free: mirrors the `state` {Recording, Stopping} membership via
        // an atomic maintained by `set_state()`. Polled from the webview/main
        // thread, so it MUST NOT take the `state` mutex (a worker can hold it
        // across a slow CoreAudio open/close → main-thread deadlock / UI
        // freeze).
        self.recording_active.load(Ordering::SeqCst)
    }

    /// Discard a cancelled startup and close an on-demand stream immediately.
    pub fn abort_recording_start(&self) {
        self.cancel_recording();
        let state = self.state.lock().unwrap();
        if matches!(*state, RecordingState::Idle)
            && matches!(*self.mode.lock().unwrap(), MicrophoneMode::OnDemand)
        {
            self.close_generation.fetch_add(1, Ordering::SeqCst);
            self.stop_microphone_stream();
        }
    }

    /// Cancel any ongoing recording without returning audio samples
    pub fn cancel_recording(&self) {
        self.invalidate_recording_readiness();
        self.cancel_generation.fetch_add(1, Ordering::AcqRel);
        let mut state = self.state.lock().unwrap();
        self.restore_recording_output();

        match *state {
            RecordingState::Recording { .. } => {
                self.set_state(&mut state, RecordingState::Stopping);
                drop(state);
                if let Some(microphone) = self.recorder.lock().unwrap().as_ref() {
                    let _ = self.collect_recording(microphone);
                }
                self.finish_recording(&mut self.state.lock().unwrap());
            }
            RecordingState::Stopping => {
                debug!("Cancellation requested while recording is stopping");
            }
            RecordingState::Idle => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_and_recorded_audio_share_only_actual_padding() {
        for len in [0, 1, 15_999, 16_000, 20_000] {
            let input = vec![0.5; len];
            let mut live = input.clone();
            let recording = pad_short_recording(input, |tail| live.extend_from_slice(tail));
            assert_eq!(live, recording);
            assert_eq!(
                recording.len(),
                if (1..16_000).contains(&len) {
                    20_000
                } else {
                    len
                }
            );
            assert!(recording[len..].iter().all(|&s| s == 0.0));
        }
    }

    #[test]
    fn readiness_wait_handles_a_closed_sink_on_both_stream_paths() {
        for warm_stream in [false, true] {
            let (sender, receiver) = mpsc::channel();
            drop(sender);
            let readiness = RecordingReadiness {
                receiver,
                generation: 1,
                started: Instant::now(),
                warm_stream,
            };
            assert!(!readiness.wait());
        }
    }

    // Read only, so running the tests never mutes anything.
    #[cfg(target_os = "macos")]
    #[test]
    fn coreaudio_mute_reads_the_same_switch_as_applescript() {
        let Some(coreaudio) = macos_output::get() else {
            return; // no output device with a mute switch, e.g. on CI
        };
        let out = std::process::Command::new("osascript")
            .args(["-e", "output muted of (get volume settings)"])
            .output()
            .unwrap();
        let applescript = String::from_utf8_lossy(&out.stdout).trim() == "true";
        assert_eq!(coreaudio, applescript);
    }

    /// A recorder error, without touching a device: the request is rejected
    /// before one is opened.
    fn recorder_error() -> handy_recorder::Error {
        let config = RecorderConfig {
            sample_rate: Some(0),
            ..RecorderConfig::speech()
        };
        match Recorder::<CaptureSink>::open(config) {
            Err(error) => error,
            Ok(_) => panic!("a 0 Hz output rate should be rejected"),
        }
    }

    #[test]
    fn recorder_errors_are_classified_through_added_context() {
        let error = recorder_error();
        assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);

        let wrapped = anyhow::Error::new(error).context("Failed to start recorder");
        assert_eq!(
            wrapped
                .downcast_ref::<handy_recorder::Error>()
                .map(handy_recorder::Error::kind),
            Some(ErrorKind::UnsupportedFormat)
        );
        assert_eq!(recording_notice_code(&wrapped), NoticeCode::RecordingFailed);
    }

    #[test]
    fn errors_from_outside_the_recorder_are_unknown() {
        assert_eq!(
            recording_notice_code(&anyhow::anyhow!("Already recording")),
            NoticeCode::RecordingFailed
        );
    }

    #[test]
    fn microphone_config_maps_the_selected_channel() {
        let all = microphone_config(None, None, false, 480);
        assert_eq!(all.channels, Channels::MixToMono);
        assert_eq!(all.sample_rate, Some(16_000));
        assert_eq!(all.frames_per_chunk, Some(480));

        let second = microphone_config(Some("id".into()), Some(1), false, 256);
        assert_eq!(second.channels, Channels::Only(1));
        assert_eq!(second.device.as_deref(), Some("id"));
        assert_eq!(second.frames_per_chunk, Some(256));
    }

    #[test]
    fn microphone_config_takes_the_headset_only_in_airpods_mode() {
        assert!(!microphone_config(None, None, false, 480).take_headset);
        assert!(microphone_config(None, None, true, 480).take_headset);
    }
}
