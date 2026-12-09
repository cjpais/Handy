use crate::input;
use crate::notices::Notice;
use crate::settings;
use crate::settings::{OverlayPosition, OverlayStyle};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize};

#[cfg(not(target_os = "macos"))]
use log::debug;

#[cfg(not(target_os = "macos"))]
use tauri::WebviewWindowBuilder;

#[cfg(target_os = "macos")]
use tauri::WebviewUrl;

#[cfg(target_os = "macos")]
use tauri_nspanel::{tauri_panel, CollectionBehavior, PanelBuilder, PanelLevel, StyleMask};

#[cfg(target_os = "linux")]
use crate::utils;

#[cfg(target_os = "linux")]
use gtk_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

#[cfg(target_os = "macos")]
tauri_panel! {
    panel!(RecordingOverlayPanel {
        config: {
            can_become_key_window: false,
            is_floating_panel: true
        }
    })
}

// Native overlay window sizes (logical points). One window is reused for every
// state and resized in `show_overlay_state`; each size need only be at least as
// large as the card it hosts (the `--ov-*` vars in RecordingOverlay.css). The
// card is CSS-anchored flush to the screen edge, so window height doesn't move
// where the card sits — only OVERLAY_TOP_OFFSET / OVERLAY_BOTTOM_OFFSET do. Keep
// these in sync with the CSS card geometry.
//
// On Windows these sizes are additionally multiplied by the accessibility text
// scale (see windows_text_scale_factor), which WebView2 applies as a zoom.
//
// Compact overlay (Minimal / transcribing / processing): the 40h pill animates
// width from 172 (--ov-rest-w) to 216 (--ov-work-w) and expands from center, so
// the window must fit the widest state plus a little slack. The longest notice
// titles need nearly all of it.
const OVERLAY_WIDTH: f64 = 266.0;
const OVERLAY_HEIGHT: f64 = 50.0;

// Actual is 394x118, just a little extra
const OVERLAY_STREAM_WIDTH: f64 = 400.0;
const OVERLAY_STREAM_HEIGHT: f64 = 120.0;

const NOTICE_STATE: &str = "notice";
const LIVE_NOTICE_STATE: &str = "live_notice";

/// How long a notice holds before the overlay fades it.
const NOTICE_HOLD: Duration = Duration::from_secs(4);

fn is_live_state(state: &str) -> bool {
    state == "streaming" || state == LIVE_NOTICE_STATE
}

fn is_notice_state(state: &str) -> bool {
    state == NOTICE_STATE || state == LIVE_NOTICE_STATE
}

/// The notice form that matches the session it replaces, so the window never
/// changes size for one. A notice with no session gets the compact form.
fn notice_state(session_is_live: bool) -> &'static str {
    if session_is_live {
        LIVE_NOTICE_STATE
    } else {
        NOTICE_STATE
    }
}

/// How long the park chain waits after scheduling the compact resize before
/// it settles. Gives the GTK main loop a moment to commit the parked frame.
/// The sleep must happen off the main thread — sleeping there would block
/// the commit (and pumping events manually via gtk::main_iteration_do kills
/// the layer surface on niri in any visibility state).
#[cfg(target_os = "linux")]
const PARK_COMMIT_SETTLE_MS: u64 = 130;

/// Overlay window size (logical) for a given UI state.
fn overlay_dimensions(state: &str) -> (f64, f64) {
    if is_live_state(state) {
        (OVERLAY_STREAM_WIDTH, OVERLAY_STREAM_HEIGHT)
    } else {
        (OVERLAY_WIDTH, OVERLAY_HEIGHT)
    }
}

static LAST_MIC_LEVEL_EMIT: AtomicU64 = AtomicU64::new(0);
const EMIT_THROTTLE_MS: u64 = 33; // ~30 FPS

#[cfg(target_os = "macos")]
const OVERLAY_TOP_OFFSET: f64 = 46.0;
#[cfg(any(target_os = "windows", target_os = "linux"))]
const OVERLAY_TOP_OFFSET: f64 = 4.0;

#[cfg(target_os = "macos")]
const OVERLAY_BOTTOM_OFFSET: f64 = 15.0;

#[cfg(any(target_os = "windows", target_os = "linux"))]
const OVERLAY_BOTTOM_OFFSET: f64 = 40.0;

/// Configures the edge and offset of a GTK layer surface. gtk-layer-shell
/// commits anchor and margin changes itself, including while the surface is
/// mapped, so changing position does not require a manual hide/show cycle.
#[cfg(target_os = "linux")]
fn configure_layer_shell_position(gtk_window: &gtk::ApplicationWindow, position: OverlayPosition) {
    let (edge, opposite_edge, margin) = match position {
        OverlayPosition::Top => (Edge::Top, Edge::Bottom, OVERLAY_TOP_OFFSET),
        OverlayPosition::Bottom => (Edge::Bottom, Edge::Top, OVERLAY_BOTTOM_OFFSET),
    };

    gtk_window.set_anchor(edge, true);
    gtk_window.set_anchor(opposite_edge, false);
    gtk_window.set_layer_shell_margin(edge, margin.round() as i32);
    gtk_window.set_layer_shell_margin(opposite_edge, 0);
}

/// Configures a GTK layer surface's position and size.
///
/// Tauri's normal `set_size` path calls `gtk_window_resize`, but layer surfaces
/// derive their dimensions from GTK's size request. gtk-layer-shell documents
/// the `set_size_request` + `resize(1, 1)` sequence for forcing a new size.
///
/// Also used to "park" the surface back at the compact size before hiding —
/// see `park_surface_compact`.
#[cfg(target_os = "linux")]
fn configure_layer_shell_surface(
    gtk_window: &gtk::ApplicationWindow,
    position: OverlayPosition,
    width: f64,
    height: f64,
) {
    use gtk::prelude::{GtkWindowExt, WidgetExt};

    configure_layer_shell_position(gtk_window, position);

    gtk_window.set_size_request(
        width.round().max(1.0) as i32,
        height.round().max(1.0) as i32,
    );
    gtk_window.resize(1, 1);
}

/// Initializes GTK layer shell for Linux overlay window
/// Returns true if layer shell was successfully initialized, false otherwise
#[cfg(target_os = "linux")]
fn init_gtk_layer_shell(overlay_window: &tauri::webview::WebviewWindow) -> bool {
    if utils::env_flag_enabled("HANDY_NO_GTK_LAYER_SHELL") {
        debug!("Skipping GTK layer shell init (HANDY_NO_GTK_LAYER_SHELL is enabled)");
        return false;
    }

    if !gtk_layer_shell::is_supported() {
        return false;
    }

    // Try to get the GTK window from the Tauri webview
    if let Ok(gtk_window) = overlay_window.gtk_window() {
        gtk_window.init_layer_shell();
        gtk_window.set_layer(Layer::Overlay);
        gtk_window.set_keyboard_mode(KeyboardMode::None);
        gtk_window.set_exclusive_zone(0);

        let overlay_position = settings::get_settings(overlay_window.app_handle()).overlay_position;
        configure_layer_shell_surface(&gtk_window, overlay_position, OVERLAY_WIDTH, OVERLAY_HEIGHT);

        let initialized = gtk_window.is_layer_window();
        LAYER_SHELL_ACTIVE.store(initialized, Ordering::SeqCst);
        return initialized;
    }
    false
}

/// Forces a window to be topmost using Win32 API (Windows only)
/// This is more reliable than Tauri's set_always_on_top which can be overridden
#[cfg(target_os = "windows")]
fn force_overlay_topmost(overlay_window: &tauri::webview::WebviewWindow) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    };

    // Clone because run_on_main_thread takes 'static
    let overlay_clone = overlay_window.clone();

    // Make sure the Win32 call happens on the UI thread
    let _ = overlay_clone.clone().run_on_main_thread(move || {
        if let Ok(hwnd) = overlay_clone.hwnd() {
            unsafe {
                // Force Z-order: make this window topmost without changing size/pos or stealing focus
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    });
}

fn get_monitor_with_cursor(app_handle: &AppHandle) -> Option<tauri::Monitor> {
    if let Some(mouse_location) = input::get_cursor_position(app_handle) {
        if let Ok(monitors) = app_handle.available_monitors() {
            for monitor in monitors {
                // On Windows both the cursor (enigo -> GetCursorPos) and the
                // monitor bounds are physical pixels, so compare them directly.
                #[cfg(target_os = "windows")]
                if is_mouse_within_monitor(mouse_location, monitor.position(), monitor.size()) {
                    return Some(monitor);
                }

                // macOS/Linux: enigo returns logical coords, so scale the bounds down.
                #[cfg(not(target_os = "windows"))]
                {
                    let scale = monitor.scale_factor();
                    let pos = PhysicalPosition::new(
                        (monitor.position().x as f64 / scale) as i32,
                        (monitor.position().y as f64 / scale) as i32,
                    );
                    let size = PhysicalSize::new(
                        (monitor.size().width as f64 / scale) as u32,
                        (monitor.size().height as f64 / scale) as u32,
                    );
                    if is_mouse_within_monitor(mouse_location, &pos, &size) {
                        return Some(monitor);
                    }
                }
            }
        }
    }

    app_handle.primary_monitor().ok().flatten()
}

fn is_mouse_within_monitor(
    mouse_pos: (i32, i32),
    monitor_pos: &PhysicalPosition<i32>,
    monitor_size: &PhysicalSize<u32>,
) -> bool {
    let (mouse_x, mouse_y) = mouse_pos;
    let PhysicalPosition {
        x: monitor_x,
        y: monitor_y,
    } = *monitor_pos;
    let PhysicalSize {
        width: monitor_width,
        height: monitor_height,
    } = *monitor_size;

    mouse_x >= monitor_x
        && mouse_x < (monitor_x + monitor_width as i32)
        && mouse_y >= monitor_y
        && mouse_y < (monitor_y + monitor_height as i32)
}

/// Returns overlay position in logical coordinates (points on macOS).
///
/// The Bottom anchor uses the macOS work area (visibleFrame) so the overlay
/// tracks the Dock — above it when shown, at the screen edge when hidden.
/// This relies on tauri 2.11's work_area.position.y fix (#14655), the same
/// bug that led PR #969 to abandon work_area for full monitor bounds. Top and
/// the other platforms keep full monitor bounds plus the fixed offsets
/// (work_area is unreliable on Wayland; Windows' offset clears the taskbar).
///
/// We must use LogicalPosition (not PhysicalPosition) because Tauri/tao
/// converts PhysicalPosition using the scale factor of the monitor the window
/// is *currently* on, which is wrong when moving cross-monitor. Windows uses
/// `place_windows_overlay` instead (no single logical space across mixed DPI).
fn calculate_overlay_position(
    app_handle: &AppHandle,
    width: f64,
    height: f64,
) -> Option<(f64, f64)> {
    let monitor = get_monitor_with_cursor(app_handle)?;
    let scale = monitor.scale_factor();
    let monitor_x = monitor.position().x as f64 / scale;
    let monitor_y = monitor.position().y as f64 / scale;
    let monitor_width = monitor.size().width as f64 / scale;

    let settings = settings::get_settings(app_handle);

    let x = monitor_x + (monitor_width - width) / 2.0;
    let y = match settings.overlay_position {
        OverlayPosition::Top => monitor_y + OVERLAY_TOP_OFFSET,
        OverlayPosition::Bottom => {
            // work_area.position shares monitor.position's global coordinate
            // space, so no monitor offset is added.
            #[cfg(target_os = "macos")]
            let bottom = {
                let wa = monitor.work_area();
                (wa.position.y as f64 + wa.size.height as f64) / scale
            };
            #[cfg(not(target_os = "macos"))]
            let bottom = monitor_y + monitor.size().height as f64 / scale;

            bottom - height - OVERLAY_BOTTOM_OFFSET
        }
    };

    Some((x, y))
}

/// Current overlay window size in logical units (points), for repositioning
/// without assuming a fixed size (compact vs. streaming).
#[cfg(not(target_os = "windows"))]
fn current_overlay_logical_size(window: &tauri::webview::WebviewWindow) -> Option<(f64, f64)> {
    let size = window.inner_size().ok()?;
    let scale = window.scale_factor().ok()?;
    Some((size.width as f64 / scale, size.height as f64 / scale))
}

#[cfg(target_os = "windows")]
static WINDOWS_OVERLAY_IS_STREAMING: AtomicBool = AtomicBool::new(false);

/// Windows accessibility text size (Settings > Accessibility > Text size), a
/// separate axis from display scaling that WebView2 applies as a document zoom.
#[cfg(target_os = "windows")]
fn windows_text_scale_factor() -> f64 {
    // Absent until the user moves the slider off 100%; stored as a percentage.
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Accessibility")
        .and_then(|key| key.get_value::<u32, _>("TextScaleFactor"))
        .map(|percent| (percent as f64 / 100.0).clamp(1.0, 2.25))
        .unwrap_or(1.0)
}

/// Overlay rectangle in the destination monitor's physical pixels, so nothing
/// is converted through the window's previous-monitor DPI.
#[cfg(target_os = "windows")]
fn windows_overlay_bounds(
    monitor_position: PhysicalPosition<i32>,
    monitor_size: PhysicalSize<u32>,
    scale: f64,
    text_scale: f64,
    logical_width: f64,
    logical_height: f64,
    overlay_position: OverlayPosition,
) -> (i32, i32, i32, i32) {
    // Grow the window with the text scale; offsets stay DPI-only since the
    // card sits flush against the window's screen-edge side.
    let content_scale = scale * text_scale;
    let width = (logical_width * content_scale).round().max(1.0) as i32;
    let height = (logical_height * content_scale).round().max(1.0) as i32;
    let x = (monitor_position.x as f64 + (monitor_size.width as f64 - width as f64) / 2.0).round()
        as i32;
    let y = match overlay_position {
        OverlayPosition::Top => {
            (monitor_position.y as f64 + OVERLAY_TOP_OFFSET * scale).round() as i32
        }
        OverlayPosition::Bottom => (monitor_position.y as f64 + monitor_size.height as f64
            - height as f64
            - OVERLAY_BOTTOM_OFFSET * scale)
            .round() as i32,
    };

    (x, y, width, height)
}

/// Moves and sizes the overlay in one native SetWindowPos, bypassing tao's
/// current-DPI logical conversion that mislands cross-monitor moves.
#[cfg(target_os = "windows")]
fn place_windows_overlay(
    app_handle: &AppHandle,
    overlay_window: &tauri::webview::WebviewWindow,
    logical_width: f64,
    logical_height: f64,
) -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};

    let monitor = get_monitor_with_cursor(app_handle)
        .ok_or_else(|| "failed to determine the monitor containing the cursor".to_string())?;
    let text_scale = windows_text_scale_factor();
    let (x, y, width, height) = windows_overlay_bounds(
        *monitor.position(),
        *monitor.size(),
        monitor.scale_factor(),
        text_scale,
        logical_width,
        logical_height,
        settings::get_settings(app_handle).overlay_position,
    );
    let hwnd = overlay_window
        .hwnd()
        .map_err(|error| format!("failed to get overlay window handle: {error}"))?;

    unsafe {
        SetWindowPos(
            hwnd,
            None,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )
        .map_err(|error| format!("failed to set overlay bounds: {error}"))?;
    }

    log::debug!(
        "windows overlay bounds: x={} y={} width={} height={} scale={} text_scale={}",
        x,
        y,
        width,
        height,
        monitor.scale_factor(),
        text_scale
    );
    Ok(())
}

/// Creates the recording overlay window and keeps it hidden by default
#[cfg(not(target_os = "macos"))]
pub fn create_recording_overlay(app_handle: &AppHandle) {
    // On Linux (Wayland), monitor detection often fails, but we don't need exact coordinates
    // for Layer Shell as we use anchors. On other platforms, we require a monitor.
    #[cfg(not(target_os = "linux"))]
    {
        let position = calculate_overlay_position(app_handle, OVERLAY_WIDTH, OVERLAY_HEIGHT);
        if position.is_none() {
            debug!("Failed to determine overlay position, not creating overlay window");
            return;
        }
    }

    // On X11 the overlay must stay resizable. tao turns resizing off on the
    // first map, and GTK then sizes a non-resizable window to its content's
    // natural size, which WebKitWebView reports as 200px tall. The window
    // grew past the 50px its position was computed for, and the card, anchored
    // to the window's bottom edge, was drawn below the screen (#1950). The
    // window has no decorations, so this offers the user nothing new.
    #[cfg(target_os = "linux")]
    let resizable = !utils::is_wayland();
    #[cfg(not(target_os = "linux"))]
    let resizable = false;

    // Position starts unset — update_overlay_position() sets the correct
    // LogicalPosition before the overlay is shown.
    let mut builder = WebviewWindowBuilder::new(
        app_handle,
        "recording_overlay",
        tauri::WebviewUrl::App("src/overlay/index.html".into()),
    )
    .title("Recording")
    .resizable(resizable)
    .inner_size(OVERLAY_WIDTH, OVERLAY_HEIGHT)
    .shadow(false)
    .maximizable(false)
    .minimizable(false)
    .closable(false)
    .accept_first_mouse(true)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .transparent(true)
    .focusable(false)
    .focused(false)
    .visible(false);

    if let Some(data_dir) = crate::portable::data_dir() {
        builder = builder.data_directory(data_dir.join("webview"));
    }

    #[allow(unused_variables)]
    match builder.build() {
        Ok(window) => {
            #[cfg(target_os = "linux")]
            {
                // Try to initialize GTK layer shell, ignore errors if compositor doesn't support it
                if init_gtk_layer_shell(&window) {
                    debug!("GTK layer shell initialized for overlay window");
                } else {
                    debug!("GTK layer shell not available, falling back to regular window");
                    // X11 fallback: otherwise the WM activates the overlay on map and steals focus (#2316)
                    if let Ok(gtk_window) = window.gtk_window() {
                        use gtk::prelude::GtkWindowExt;
                        gtk_window.set_focus_on_map(false);
                    }
                }
            }

            // The frontend acknowledges the unmount via the overlay_hidden_ack
            // command (see HIDDEN_ACK / set_hidden_ack).
            debug!("Recording overlay window created successfully (hidden)");
        }
        Err(e) => {
            debug!("Failed to create recording overlay window: {}", e);
        }
    }
}

/// Creates the recording overlay panel and keeps it hidden by default (macOS)
#[cfg(target_os = "macos")]
pub fn create_recording_overlay(app_handle: &AppHandle) {
    if let Some((x, y)) = calculate_overlay_position(app_handle, OVERLAY_WIDTH, OVERLAY_HEIGHT) {
        // PanelBuilder creates a Tauri window then converts it to NSPanel.
        // The window remains registered, so get_webview_window() still works.
        match PanelBuilder::<_, RecordingOverlayPanel>::new(app_handle, "recording_overlay")
            .url(WebviewUrl::App("src/overlay/index.html".into()))
            .title("Recording")
            .position(tauri::Position::Logical(tauri::LogicalPosition { x, y }))
            .level(PanelLevel::Status)
            .size(tauri::Size::Logical(tauri::LogicalSize {
                width: OVERLAY_WIDTH,
                height: OVERLAY_HEIGHT,
            }))
            .has_shadow(false)
            .transparent(true)
            .no_activate(true)
            .corner_radius(0.0)
            .style_mask(StyleMask::empty().borderless().nonactivating_panel())
            .with_window(|w| w.decorations(false).transparent(true).focusable(false))
            .collection_behavior(
                CollectionBehavior::new()
                    .can_join_all_spaces()
                    .full_screen_auxiliary(),
            )
            .build()
        {
            Ok(panel) => {
                panel.hide();
            }
            Err(e) => {
                log::error!("Failed to create recording overlay panel: {}", e);
            }
        }
    }
}

/// Logical visibility of the overlay surface. All transitions are driven
/// through the controller below instead of fire-and-forget show/hide calls.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OverlayPhase {
    Hidden,
    Visible,
    /// A hide chain (park + commit, then unmap) is in flight.
    Hiding,
}

/// What the overlay should settle into. A show arriving mid-hide rewrites
/// `want` instead of racing the chain; the chain applies it at the end.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Desired {
    Hidden,
    /// The card to present once this takes effect. `mic_ready` rides along so
    /// readiness observed while the show was deferred is replayed by the very
    /// application of that show — bundled with the card it belongs to, it can
    /// neither be overtaken by it nor outlive its session.
    Visible {
        state: String,
        mic_ready: bool,
    },
}

struct OverlayController {
    phase: OverlayPhase,
    /// Id of the operation that currently owns the overlay (a transcription
    /// start). Doubles as the id seed: `begin_operation` increments it in
    /// place. Hides carrying an older id are ignored, so a stale hide from a
    /// finished operation can never unmap a newer session's overlay.
    operation_id: u64,
    want: Desired,
    /// Whether the mapped surface is currently sized for streaming. A show
    /// targeting the same size class the surface is already mapped at
    /// produces no resize — and without a resize WebKitGTK repaints
    /// incrementally, blending the previous card's pixels under the new
    /// content.
    mapped_streaming: bool,
}

static OVERLAY: Mutex<OverlayController> = Mutex::new(OverlayController {
    phase: OverlayPhase::Hidden,
    operation_id: 0,
    want: Desired::Hidden,
    mapped_streaming: false,
});

impl OverlayController {
    /// A new transcription takes over overlay ownership; hides from older
    /// operations become no-ops.
    fn begin_operation(&mut self) -> u64 {
        self.operation_id += 1;
        self.operation_id
    }

    /// Mutation half of `show_overlay_state`: rewrite `want`, then apply
    /// immediately unless a hide chain is in flight (a deferred show is
    /// applied by the chain end instead) or the show targets the size the
    /// surface is already mapped at. That same-size case is converted into a
    /// park chain (`ParkShow`): without a resize WebKitGTK repaints
    /// incrementally, so the previous card's pixels blend under the new
    /// content — the ghost-card hybrid on the streaming→streaming restart.
    fn request_show(&mut self, state: &str, mapped_same_size: bool) -> ShowEffect {
        // Every show describes a fresh presentation, so the readiness latch
        // resets here by construction: one session's warm microphone can
        // never bleed into another card's arming animation.
        self.want = Desired::Visible {
            state: state.to_string(),
            mic_ready: false,
        };
        let effect = decide_show(self.phase);
        if effect == ShowEffect::Immediate {
            if self.phase == OverlayPhase::Visible && mapped_same_size {
                // Park the mapped surface and re-apply this show at the chain
                // end, after the shrink's forced full repaint.
                self.phase = OverlayPhase::Hiding;
                return ShowEffect::ParkShow;
            }
            self.phase = OverlayPhase::Visible;
        }
        effect
    }

    /// Mutation half of `hide_recording_overlay`: consult `decide_hide` and
    /// mutate accordingly (chain start / retarget / ignore).
    fn request_hide(&mut self, operation_id: u64) -> HideDecision {
        let decision = decide_hide(self.phase, operation_id, self.operation_id);
        match decision {
            HideDecision::Ignore => {}
            HideDecision::RetargetChain => {
                // A chain is already running (fast stop after a re-trigger):
                // re-target it, its end will unmap.
                self.want = Desired::Hidden;
            }
            HideDecision::StartChain => {
                self.phase = OverlayPhase::Hiding;
                self.want = Desired::Hidden;
            }
        }
        decision
    }

    /// The input stream delivered its first samples. Latches readiness onto
    /// the pending card and reports whether delivery must be withheld: while
    /// a hide chain defers the show, the chain end re-emits right after its
    /// deferred `show-overlay`, keeping that order intact on the frontend.
    fn note_mic_ready(&mut self) -> bool {
        let latched = match &mut self.want {
            Desired::Visible { mic_ready, .. } => {
                *mic_ready = true;
                true
            }
            Desired::Hidden => false,
        };
        self.phase == OverlayPhase::Hiding && latched
    }

    /// The hide-chain end: apply `want`. Visible re-shows without unmapping.
    /// On Hidden the phase flips while the caller still holds the lock across
    /// the unmap, so a concurrent show cannot slip between the unmap and the
    /// phase transition.
    fn settle_chain_end(&mut self) -> Desired {
        match self.want.clone() {
            want @ Desired::Visible { .. } => {
                self.phase = OverlayPhase::Visible;
                want
            }
            Desired::Hidden => {
                self.phase = OverlayPhase::Hidden;
                Desired::Hidden
            }
        }
    }

    /// The overlay window is gone — settle so future shows apply immediately
    /// instead of deferring to a chain that will never end.
    fn reset_to_hidden(&mut self) {
        self.phase = OverlayPhase::Hidden;
        self.want = Desired::Hidden;
    }
}

/// What a hide request should do, given the controller state.
#[derive(Debug, PartialEq, Eq)]
enum HideDecision {
    /// Stale operation id, duplicate hide, or already hidden.
    Ignore,
    /// Overlay is up: start the hide chain.
    StartChain,
    /// A chain is already running for this op: just re-target it to Hidden.
    RetargetChain,
}

fn decide_hide(phase: OverlayPhase, operation_id: u64, current_operation_id: u64) -> HideDecision {
    if operation_id != current_operation_id {
        return HideDecision::Ignore;
    }
    match phase {
        OverlayPhase::Visible => HideDecision::StartChain,
        OverlayPhase::Hiding => HideDecision::RetargetChain,
        OverlayPhase::Hidden => HideDecision::Ignore,
    }
}

/// Whether a show applies its geometry immediately or is deferred to the
/// running hide chain's end (which re-shows instead of unmapping).
#[derive(Debug, PartialEq, Eq)]
enum ShowEffect {
    Immediate,
    Deferred,
    /// The show arrived while visible at the same surface size: apply it via
    /// a park chain (unmount → shrink → re-show) instead of in place.
    ParkShow,
}

fn decide_show(phase: OverlayPhase) -> ShowEffect {
    match phase {
        OverlayPhase::Hiding => ShowEffect::Deferred,
        _ => ShowEffect::Immediate,
    }
}

/// Starts a new overlay-owning operation (a transcription start) and returns
/// its id. Hides from older operations become no-ops.
pub fn begin_operation() -> u64 {
    let operation_id = OVERLAY.lock().unwrap().begin_operation();
    log::debug!("overlay: begin_operation -> op{operation_id}");
    operation_id
}

/// The id of the operation that currently owns the overlay.
pub fn current_op() -> u64 {
    OVERLAY.lock().unwrap().operation_id
}

fn show_overlay_state(app_handle: &AppHandle, state: &str) {
    // Whether the overlay shows at all is governed by overlay_style; position
    // only chooses Top vs Bottom placement. Checked here (off the main thread)
    // so the common overlay-disabled case never pays for a main-thread hop.
    let settings = settings::get_settings(app_handle);
    if settings.overlay_style == OverlayStyle::None {
        return;
    }
    if is_notice_state(state) {
        // A notice replaces the session it reports on, so the overlay no
        // longer shows a session while one is up.
        OVERLAY_SESSION_SHOWING.store(false, Ordering::SeqCst);
    } else {
        OVERLAY_SESSION_SHOWING.store(true, Ordering::SeqCst);
        OVERLAY_SESSION_LIVE.store(is_live_state(state), Ordering::SeqCst);
        // A session takes the overlay back: drop any pending notice payload.
        *OVERLAY_NOTICE.lock().unwrap() = None;
    }

    let effect = {
        let mut controller = OVERLAY.lock().unwrap();
        // A show whose target size equals the currently mapped size forces no
        // resize — WebKitGTK then repaints incrementally and the previous
        // card's pixels blend under the new content (the ghost-card hybrid on
        // the streaming→streaming restart). request_show converts that case
        // into a park chain.
        let mapped_same_size = controller.mapped_streaming == is_live_state(state);
        controller.request_show(state, mapped_same_size)
    };
    match effect {
        ShowEffect::Deferred => {
            log::debug!("overlay: show '{state}' deferred to the in-flight hide chain");
            // A hide chain is in flight: it finishes the park repaint, then
            // re-shows this state at the end without ever unmapping. Emitting
            // or resizing now would paint the new card into the compact
            // parked frame; deferring keeps the parked scene transparent.
            return;
        }
        ShowEffect::ParkShow => {
            log::debug!(
                "overlay: show '{state}' while visible at the same size; parking for a full repaint"
            );
            start_park_chain(app_handle);
            return;
        }
        ShowEffect::Immediate => {}
    }

    // The rest queries monitors and the cursor and mutates window geometry. On
    // Linux the monitor/cursor lookups hit GDK/Xlib on the process's shared X11
    // connection, which is only safe from the GTK main thread — running them on
    // a background thread corrupts the connection and hard-crashes the app
    // (issue #227). Hop to the main thread on every platform to keep the
    // geometry path uniform (a no-op cost on Windows, and it also keeps macOS's
    // NSScreen access main-thread-correct). run_on_main_thread runs the closure
    // inline when already on the main thread, so this never deadlocks.
    let handle = app_handle.clone();
    let state = state.to_string();
    let _ = app_handle.run_on_main_thread(move || show_overlay_state_on_main(&handle, &state));
}

/// Layer-shell show path (Linux + gtk-layer-shell): anchor and size the
/// surface, then show it. Returns false when layer shell is inactive so the
/// caller falls through to the default geometry path. Note the preserved
/// quirk: a failure to access the GTK window logs an error but still shows
/// the window and reports handled — routing a configured layer surface
/// through the default `set_size` path would be wrong.
#[cfg(target_os = "linux")]
fn show_with_layer_shell(
    app_handle: &AppHandle,
    overlay_window: &tauri::WebviewWindow,
    width: f64,
    height: f64,
) -> bool {
    if !LAYER_SHELL_ACTIVE.load(Ordering::SeqCst) {
        return false;
    }
    let position = settings::get_settings(app_handle).overlay_position;
    match overlay_window.gtk_window() {
        Ok(gtk_window) => configure_layer_shell_surface(&gtk_window, position, width, height),
        Err(error) => log::error!("Failed to access GTK overlay window: {error}"),
    }
    let _ = overlay_window.show();
    true
}

/// Default show path: size, position on the cursor's monitor, then show.
/// The platform mechanics stay inline on purpose — the per-step debug
/// timings describe exactly this sequence and its cfg boundaries (the
/// layer-shell path never produced them).
fn apply_default_geometry(
    app_handle: &AppHandle,
    overlay_window: &tauri::WebviewWindow,
    state: &str,
    width: f64,
    height: f64,
) {
    let size_started = std::time::Instant::now();
    #[cfg(not(target_os = "windows"))]
    let _ = overlay_window.set_size(tauri::Size::Logical(tauri::LogicalSize { width, height }));
    #[cfg(target_os = "windows")]
    WINDOWS_OVERLAY_IS_STREAMING.store(is_live_state(state), Ordering::Relaxed);
    let size_elapsed = size_started.elapsed();

    let pos_started = std::time::Instant::now();
    #[cfg(not(target_os = "windows"))]
    let set_pos_elapsed =
        if let Some((x, y)) = calculate_overlay_position(app_handle, width, height) {
            let set_pos_started = std::time::Instant::now();
            let _ = overlay_window
                .set_position(tauri::Position::Logical(tauri::LogicalPosition { x, y }));
            set_pos_started.elapsed()
        } else {
            std::time::Duration::ZERO
        };
    #[cfg(target_os = "windows")]
    let set_pos_elapsed = {
        let set_pos_started = std::time::Instant::now();
        if let Err(error) = place_windows_overlay(app_handle, overlay_window, width, height) {
            log::error!("Failed to place recording overlay: {error}");
        }
        set_pos_started.elapsed()
    };
    let pos_calc_elapsed = pos_started.elapsed() - set_pos_elapsed;

    let show_started = std::time::Instant::now();
    let _ = overlay_window.show();
    let show_elapsed = show_started.elapsed();

    // On Windows, aggressively re-assert "topmost" in the native Z-order after showing
    #[cfg(target_os = "windows")]
    force_overlay_topmost(overlay_window);

    // Re-assert bounds after show(): the pre-show move crosses the DPI
    // boundary, and tao's WM_DPICHANGED reflow clobbers the first placement.
    #[cfg(target_os = "windows")]
    if let Err(error) = place_windows_overlay(app_handle, overlay_window, width, height) {
        log::error!("Failed to re-assert recording overlay position: {error}");
    }

    log::debug!(
        "overlay '{}': set_size={:?} pos_calc={:?} set_pos={:?} show={:?}",
        state,
        size_elapsed,
        pos_calc_elapsed,
        set_pos_elapsed,
        show_elapsed
    );
}

fn show_overlay_state_on_main(app_handle: &AppHandle, state: &str) {
    // Size the overlay for this state (compact vs. streaming), then position it.
    let (width, height) = overlay_dimensions(state);
    let Some(overlay_window) = app_handle.get_webview_window("recording_overlay") else {
        return;
    };
    #[cfg(target_os = "linux")]
    let shown_with_layer_shell = show_with_layer_shell(app_handle, &overlay_window, width, height);
    #[cfg(not(target_os = "linux"))]
    let shown_with_layer_shell = false;

    if !shown_with_layer_shell {
        apply_default_geometry(app_handle, &overlay_window, state, width, height);
    }

    if is_notice_state(state) {
        // Deliver the notice before the state that displays it. A show
        // re-applied at a hide-chain end reaches this path too, after the
        // frontend dropped the previous notice, so it must be re-sent.
        if let Some(notice) = OVERLAY_NOTICE.lock().unwrap().clone() {
            let _ = overlay_window.emit("overlay-notice", notice);
        }
    }

    log::debug!("overlay: emit show-overlay '{state}'");
    let _ = overlay_window.emit("show-overlay", state);
    OVERLAY.lock().unwrap().mapped_streaming = is_live_state(state);
}

/// Notify the visible recording overlay that the input stream has delivered its
/// first sample chunk. Audio feedback uses the same backend readiness signal,
/// but this targeted event is skipped when overlays are disabled.
pub fn emit_recording_ready(app_handle: &AppHandle) {
    if !OVERLAY_ENABLED.load(Ordering::Relaxed) {
        return;
    }

    // Showing the overlay is queued onto the main thread, and so is readiness
    // below: queue order makes the frontend see recording-ready strictly after
    // show-overlay. When a hide chain defers the show instead, latch readiness
    // onto the pending card — the chain end delivers it right after the
    // deferred show-overlay, so the just-reset arming state is immediately
    // re-armed and never left stuck waiting for a sample that already passed.
    if OVERLAY.lock().unwrap().note_mic_ready() {
        log::debug!(
            "recording-ready: withheld behind a deferred show; the chain end will replay it"
        );
        return;
    }

    let handle = app_handle.clone();
    let _ = app_handle.run_on_main_thread(move || {
        let _ = handle.emit_to("recording_overlay", "recording-ready", ());
    });
}

/// Shows the recording overlay window with fade-in animation
pub fn show_recording_overlay(app_handle: &AppHandle) {
    show_overlay_state(app_handle, "recording");
}

/// Shows the larger streaming overlay that displays live transcription text
pub fn show_streaming_overlay(app_handle: &AppHandle) {
    show_overlay_state(app_handle, "streaming");
}

/// Shows the transcribing overlay window
pub fn show_transcribing_overlay(app_handle: &AppHandle) {
    show_overlay_state(app_handle, "transcribing");
}

/// Shows the processing overlay window
pub fn show_processing_overlay(app_handle: &AppHandle) {
    show_overlay_state(app_handle, "processing");
}

/// Shows `notice` in place of the session's overlay and fades it after
/// [`NOTICE_HOLD`] unless something newer has shown. With the overlay off, it
/// still hides the session's overlay in case the setting changed mid-session.
pub fn show_overlay_notice(app_handle: &AppHandle, notice: &Notice) {
    if !OVERLAY_ENABLED.load(Ordering::Relaxed) {
        hide_recording_overlay(app_handle, current_op());
        return;
    }

    // The notice takes overlay ownership: the id keeps its hold timer and the
    // footer's dismiss from ever hiding a newer session that replaced it.
    let notice_op = begin_operation();
    OVERLAY_NOTICE_OP.store(notice_op, Ordering::SeqCst);
    *OVERLAY_NOTICE.lock().unwrap() = Some(notice.clone());

    let state = notice_state(OVERLAY_SESSION_LIVE.load(Ordering::SeqCst));
    // Goes through the controller like any other show, so a hide chain in
    // flight defers it to the chain end (which re-emits the notice payload).
    show_overlay_state(app_handle, state);

    let handle = app_handle.clone();
    std::thread::spawn(move || {
        std::thread::sleep(NOTICE_HOLD);
        hide_recording_overlay(&handle, notice_op);
    });
}

/// Hides the notice early, unless a new session has replaced it.
pub fn dismiss_overlay_notice(app_handle: &AppHandle) {
    // A hide carrying the notice's own id only takes effect while that notice
    // still owns the overlay; a newer session's id makes it a no-op.
    hide_recording_overlay(app_handle, OVERLAY_NOTICE_OP.load(Ordering::SeqCst));
}

pub fn is_session_showing() -> bool {
    OVERLAY_SESSION_SHOWING.load(Ordering::SeqCst)
}

/// Updates the overlay window position based on current settings
pub fn update_overlay_position(app_handle: &AppHandle) {
    // Positioning queries monitors/cursor (GDK/Xlib on Linux) and moves the
    // window, so it must run on the main thread — see show_overlay_state.
    let handle = app_handle.clone();
    let _ = app_handle.run_on_main_thread(move || update_overlay_position_on_main(&handle));
}

fn update_overlay_position_on_main(app_handle: &AppHandle) {
    if let Some(overlay_window) = app_handle.get_webview_window("recording_overlay") {
        #[cfg(target_os = "linux")]
        if LAYER_SHELL_ACTIVE.load(Ordering::SeqCst) {
            let position = settings::get_settings(app_handle).overlay_position;
            match overlay_window.gtk_window() {
                Ok(gtk_window) => configure_layer_shell_position(&gtk_window, position),
                Err(error) => log::error!("Failed to access GTK overlay window: {error}"),
            }
            return;
        }

        #[cfg(target_os = "windows")]
        {
            let state = if WINDOWS_OVERLAY_IS_STREAMING.load(Ordering::Relaxed) {
                "streaming"
            } else {
                "recording"
            };
            let (width, height) = overlay_dimensions(state);
            if let Err(error) = place_windows_overlay(app_handle, &overlay_window, width, height) {
                log::error!("Failed to update recording overlay position: {error}");
            }
        }

        #[cfg(not(target_os = "windows"))]
        {
            // Use the window's current size so centering stays correct whether the
            // overlay is in compact or streaming layout.
            let (width, height) = current_overlay_logical_size(&overlay_window)
                .unwrap_or((OVERLAY_WIDTH, OVERLAY_HEIGHT));
            if let Some((x, y)) = calculate_overlay_position(app_handle, width, height) {
                let _ = overlay_window
                    .set_position(tauri::Position::Logical(tauri::LogicalPosition { x, y }));
            }
        }
    }
}

/// Set while the overlay shows a recording or transcribing session.
static OVERLAY_SESSION_SHOWING: AtomicBool = AtomicBool::new(false);

/// Whether the overlay's current session uses the Live window. The style alone
/// can't say: a model that doesn't stream gets the compact pill under Live too.
static OVERLAY_SESSION_LIVE: AtomicBool = AtomicBool::new(false);

/// The operation id that owns the notice on the overlay. A notice takes
/// ownership with `begin_operation`, so its hold timer and the footer's
/// dismiss action can only ever hide the notice they belong to.
static OVERLAY_NOTICE_OP: AtomicU64 = AtomicU64::new(u64::MAX);

/// The notice payload to re-emit whenever the overlay applies a notice state.
/// A deferred show (the chain end re-shows after the frontend unmounted) must
/// deliver it again, or the notice card would come back empty.
static OVERLAY_NOTICE: Mutex<Option<Notice>> = Mutex::new(None);

/// Hides the recording overlay window.
///
/// `operation_id` must be the id of the operation that owns the overlay being
/// hidden (see `begin_operation`). A hide carrying an older id is a no-op, so
/// a stale hide from a finished transcription can never unmap the overlay of
/// a newer session that started meanwhile.
pub fn hide_recording_overlay(app_handle: &AppHandle, operation_id: u64) {
    {
        let mut controller = OVERLAY.lock().unwrap();
        let decision = controller.request_hide(operation_id);
        log::debug!("overlay: hide op{operation_id} -> {decision:?}");
        match decision {
            HideDecision::Ignore | HideDecision::RetargetChain => return,
            HideDecision::StartChain => {}
        }
    }
    OVERLAY_SESSION_SHOWING.store(false, Ordering::SeqCst);
    OVERLAY_SESSION_LIVE.store(false, Ordering::SeqCst);
    // Always hide the overlay regardless of settings - if setting was changed while recording,
    // we still want to hide it properly
    start_park_chain(app_handle);
}

/// Starts a park chain: arm a fresh ack round, ask the frontend to unmount
/// the card, then spawn the chain thread. Shared by `hide_recording_overlay`
/// and the same-size `ParkShow` path in `show_overlay_state`; both reach this
/// only through a transition into `Hiding`, and any further request while
/// `Hiding` retargets or defers instead, so at most one chain is ever in
/// flight. When the overlay window is gone, resets the controller so future
/// shows are not deferred forever behind a chain that can never run.
fn start_park_chain(app_handle: &AppHandle) {
    let Some(overlay_window) = app_handle.get_webview_window("recording_overlay") else {
        OVERLAY_SESSION_SHOWING.store(false, Ordering::SeqCst);
        OVERLAY_SESSION_LIVE.store(false, Ordering::SeqCst);
        OVERLAY.lock().unwrap().reset_to_hidden();
        return;
    };
    // Fresh ack round: the store must precede the emit and the spawn — the
    // chain thread starts polling immediately, and a stale `true` from a
    // previous round would park without waiting for this round's unmount.
    HIDDEN_ACK.store(false, Ordering::Relaxed);
    // Emit event so the frontend unmounts the card. Note: the frontend
    // returns null when not visible, so no fade actually plays and there
    // is no animation delay worth waiting for.
    log::debug!("overlay: emit hide-overlay");
    let _ = overlay_window.emit("hide-overlay", ());
    spawn_park_chain(app_handle, overlay_window);
}

/// Waits until the webview actually unmounted the card and the empty frame
/// rendered (the ack). A blind sleep here raced a busy GTK main thread: the
/// parked frame then kept the old card clipped to the compact viewport, and
/// re-show blended those stale pixels over the next session. Bounded so a
/// dead webview cannot stall hides forever.
#[cfg(target_os = "linux")]
fn wait_for_hidden_ack() {
    let started = std::time::Instant::now();
    let ack_deadline = started + std::time::Duration::from_millis(500);
    loop {
        if HIDDEN_ACK.load(Ordering::Relaxed) {
            return;
        }
        if std::time::Instant::now() >= ack_deadline {
            let want = OVERLAY.lock().unwrap().want.clone();
            log::warn!(
                "overlay: hide ack timeout after {}ms (want={want:?}); parking anyway",
                started.elapsed().as_millis()
            );
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Shrinks the mapped layer surface back to the compact size — the park.
///
/// WebKitGTK on Wayland repaints only damaged regions, so a surface unmapped
/// mid-transition keeps stale pixels in its reused buffers (the "ghost card"
/// glitch) — or maps again with no fresh frame at all, showing nothing.
/// Shrinking while the surface is still mapped is a real size change and
/// forces a full repaint with fresh pixels. This runs UNCONDITIONALLY, even
/// when a re-trigger will re-show the overlay at the chain end — the park is
/// the repaint mechanism, skipping it is what brought the ghost back on
/// mid-chain re-triggers.
///
/// The settle sleep after the hop must happen off the main thread (see
/// `PARK_COMMIT_SETTLE_MS`). A failed hop is no reason to abort the chain:
/// the chain end below is scheduled regardless.
#[cfg(target_os = "linux")]
fn park_surface_compact(overlay_window: &tauri::WebviewWindow) {
    let park_window = overlay_window.clone();
    let _ = overlay_window.run_on_main_thread(move || {
        if let Ok(gtk_window) = park_window.gtk_window() {
            let position = settings::get_settings(park_window.app_handle()).overlay_position;
            configure_layer_shell_surface(&gtk_window, position, OVERLAY_WIDTH, OVERLAY_HEIGHT);
            // The surface is mapped at the compact size now.
            OVERLAY.lock().unwrap().mapped_streaming = false;
        }
    });
    std::thread::sleep(std::time::Duration::from_millis(PARK_COMMIT_SETTLE_MS));
}

/// The chain end: settle the controller and apply the outcome. MUST run on
/// the main thread. On Hidden this unmaps while still holding the OVERLAY
/// lock, so a concurrent show cannot slip between the unmap and the phase
/// transition; on Visible it re-shows the state that arrived while the chain
/// was parking — resizing compact -> target forces the full repaint — and
/// replays the mic-readiness that was withheld behind the deferred show.
fn apply_chain_end(app_handle: &AppHandle, overlay_window: &tauri::WebviewWindow) {
    let want = {
        let mut controller = OVERLAY.lock().unwrap();
        match controller.settle_chain_end() {
            want @ Desired::Visible { .. } => Some(want),
            Desired::Hidden => {
                log::debug!("overlay: chain end -> unmap");
                // settle_chain_end already flipped the phase to
                // Hidden; keep holding the lock across hide() so a
                // concurrent show cannot slip between the unmap
                // and the phase transition.
                controller.mapped_streaming = false;
                let _ = overlay_window.hide();
                None
            }
        }
    };
    if let Some(Desired::Visible { state, mic_ready }) = want {
        log::debug!("overlay: chain end -> re-show '{state}' (mic_ready={mic_ready})");
        show_overlay_state_on_main(app_handle, &state);
        if mic_ready {
            // Samples were already flowing while the park hid the
            // old card, so recording-ready was withheld. Deliver it
            // immediately — this runs after the show-overlay emitted
            // above, and it is the last chance: the frontend's show
            // handler reset its arming state synchronously and no
            // further readiness event will ever come.
            let _ = app_handle.emit_to("recording_overlay", "recording-ready", ());
        }
    }
}

/// The park chain shared by hide and same-size show: wait for the frontend's
/// unmount ack, shrink the mapped surface to the compact size (a real resize
/// forces a full repaint with fresh pixels), then settle — unmap, or re-show
/// whatever show arrived while the chain was parking.
fn spawn_park_chain(app_handle: &AppHandle, overlay_window: tauri::WebviewWindow) {
    let handle = app_handle.clone();
    std::thread::spawn(move || {
        // The park itself is layer-shell-specific; without it (X11 fallback,
        // HANDY_NO_GTK_LAYER_SHELL) the chain reduces to an unmount/remount
        // cycle, which is fine — the ghost bug is layer-surface buffer reuse.
        #[cfg(target_os = "linux")]
        if LAYER_SHELL_ACTIVE.load(Ordering::SeqCst) {
            wait_for_hidden_ack();
            park_surface_compact(&overlay_window);
        }

        log::debug!("overlay: hide chain parked; scheduling the chain-end closure");
        let end_window = overlay_window.clone();
        let apply_outcome = overlay_window.run_on_main_thread(move || {
            apply_chain_end(&handle, &end_window);
        });
        if apply_outcome.is_err() {
            // Scheduling the chain-end closure failed (e.g. the app is
            // shutting down). Settle the controller so later shows are not
            // deferred forever behind a chain that can never finish.
            log::error!("Failed to schedule overlay hide-chain end; resetting controller");
            OVERLAY.lock().unwrap().reset_to_hidden();
        }
    });
}

/// Marks the hide-overlay unmount as committed (see HIDDEN_ACK). Invoked by
/// the frontend via the `overlay_hidden_ack` command.
pub fn set_hidden_ack() {
    log::info!("overlay: hidden-ack received");
    HIDDEN_ACK.store(true, Ordering::Relaxed);
}

// Cached "overlay is enabled" flag, kept in sync with overlay_style. Avoids
// reading the Tauri store on every audio callback (~24 Hz during recording).
// Defaults to false so the audio path doesn't emit until lib.rs::setup
// populates the cache from initial settings.
static OVERLAY_ENABLED: AtomicBool = AtomicBool::new(false);

/// Tracks whether gtk-layer-shell was successfully initialized (Linux only).
/// Used to skip layer-shell calls when the window is a regular fallback.
#[cfg(target_os = "linux")]
static LAYER_SHELL_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Set by the frontend once the hide-overlay unmount has actually rendered
/// (see RecordingOverlay.tsx). The hide chain parks the surface only after
/// this fires: a blind delay lets a busy GTK main thread bake the old card
/// into the parked frame, and re-show then blends those stale pixels over
/// the next session (the ghost-card hybrid).
///
/// The flag is payload-less, which is safe only because at most one park
/// chain is ever in flight (both chain starts transition into `Hiding` under
/// the OVERLAY lock — see `start_park_chain`). Known limitation: an ack
/// delayed past a full chain round (reachable only once the 500 ms timeout
/// has already fired) can land after the next round's reset and falsely
/// satisfy it — pathological webview-overload territory; correlate rounds
/// with a payload if this ever needs to change.
static HIDDEN_ACK: AtomicBool = AtomicBool::new(false);

/// Update the cached overlay-enabled flag. Called from `lib.rs` at
/// startup after settings load, and from `change_overlay_style_setting`
/// whenever the user changes whether the overlay is shown.
pub fn update_overlay_enabled_cache(enabled: bool) {
    OVERLAY_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn emit_levels(app_handle: &AppHandle, levels: &[f32]) {
    // Skip emission when the overlay is disabled. The recording_overlay
    // window is created at boot regardless of overlay_style, so without this
    // guard a hidden overlay's WebKit subprocess still
    // processes every event. Each event drives some kind of WebKit
    // C++ allocation that accumulates without bound (mechanism not
    // directly characterized; see issue #1279 for the investigation).
    // For users with `overlay_style: none` (the Linux default) this skip
    // eliminates the upstream driver of that accumulation.
    if !OVERLAY_ENABLED.load(Ordering::Relaxed) {
        return;
    }

    // Throttle to ~30 FPS. Even with the overlay enabled, the raw audio
    // callback fires far faster than the UI needs; capping emission rate
    // cuts the per-frame `eval_script`/IPC volume that drives the wry
    // memory growth in issue #1279 (upstream tauri-apps/wry#1489).
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let last = LAST_MIC_LEVEL_EMIT.load(Ordering::Relaxed);
    if now.saturating_sub(last) < EMIT_THROTTLE_MS {
        return;
    }
    LAST_MIC_LEVEL_EMIT.store(now, Ordering::Relaxed);

    // Target only the overlay window. In Tauri 2 both `AppHandle::emit`
    // and `WebviewWindow::emit` broadcast to all webviews; Tauri's
    // listener filter then skips webviews with no registered listener
    // for the event, so the settings webview never received `mic-level`.
    // But the previous dual-call pattern still produced two `eval_script`
    // calls to the overlay per audio callback (one from each .emit()).
    // `emit_to` with the overlay's window label produces a single
    // eval_script call per callback, cutting the per-callback WebKit
    // dispatch work in half.
    let _ = app_handle.emit_to("recording_overlay", "mic-level", levels);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_keeps_the_size_of_its_session() {
        for (session, live) in [("streaming", true), ("recording", false)] {
            assert_eq!(
                overlay_dimensions(notice_state(is_live_state(session))),
                overlay_dimensions(session)
            );
            assert_eq!(is_live_state(session), live);
        }
    }

    #[test]
    fn monitor_hit_test_uses_half_open_physical_bounds() {
        let position = PhysicalPosition::new(-2560, -200);
        let size = PhysicalSize::new(2560, 1440);

        assert!(is_mouse_within_monitor((-2560, -200), &position, &size));
        assert!(is_mouse_within_monitor((-1, 1239), &position, &size));
        assert!(!is_mouse_within_monitor((0, 0), &position, &size));
        assert!(!is_mouse_within_monitor((-1, 1240), &position, &size));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_cursor_hit_test_does_not_scale_physical_monitor_bounds() {
        let position = PhysicalPosition::new(1920, 0);
        let size = PhysicalSize::new(3840, 2160);
        let cursor = (5000, 1000);

        assert!(is_mouse_within_monitor(cursor, &position, &size));

        // This is the old mixed-coordinate comparison. It excludes a cursor
        // that is visibly inside a secondary display running at 150%.
        let scale = 1.5;
        let logical_position = PhysicalPosition::new(
            (position.x as f64 / scale) as i32,
            (position.y as f64 / scale) as i32,
        );
        let logical_size = PhysicalSize::new(
            (size.width as f64 / scale) as u32,
            (size.height as f64 / scale) as u32,
        );
        assert!(!is_mouse_within_monitor(
            cursor,
            &logical_position,
            &logical_size
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_overlay_bounds_use_destination_monitor_scale() {
        let monitor_position = PhysicalPosition::new(1920, 0);
        let monitor_size = PhysicalSize::new(3840, 2160);

        assert_eq!(
            windows_overlay_bounds(
                monitor_position,
                monitor_size,
                1.5,
                1.0,
                OVERLAY_WIDTH,
                OVERLAY_HEIGHT,
                OverlayPosition::Bottom,
            ),
            (3641, 2025, 399, 75)
        );
        assert_eq!(
            windows_overlay_bounds(
                monitor_position,
                monitor_size,
                1.5,
                1.0,
                OVERLAY_WIDTH,
                OVERLAY_HEIGHT,
                OverlayPosition::Top,
            ),
            (3641, 6, 399, 75)
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_overlay_bounds_support_negative_monitor_origins() {
        assert_eq!(
            windows_overlay_bounds(
                PhysicalPosition::new(-2560, -200),
                PhysicalSize::new(2560, 1440),
                1.25,
                1.0,
                OVERLAY_STREAM_WIDTH,
                OVERLAY_STREAM_HEIGHT,
                OverlayPosition::Bottom,
            ),
            (-1530, 1040, 500, 150)
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_overlay_bounds_grow_with_text_scale_without_moving_the_anchored_edge() {
        let monitor_position = PhysicalPosition::new(-2560, -200);
        let monitor_size = PhysicalSize::new(2560, 1440);

        let (x, y, width, height) = windows_overlay_bounds(
            monitor_position,
            monitor_size,
            1.25,
            1.1,
            OVERLAY_STREAM_WIDTH,
            OVERLAY_STREAM_HEIGHT,
            OverlayPosition::Bottom,
        );
        // 400x120 logical at 1.25 DPI x 1.1 text, still centered horizontally.
        assert_eq!((x, y, width, height), (-1555, 1025, 550, 165));
        // Bottom edge unchanged from the 1.0 case above (1040 + 150).
        assert_eq!(y + height, 1190);

        let (_, top_y, _, _) = windows_overlay_bounds(
            monitor_position,
            monitor_size,
            1.25,
            1.1,
            OVERLAY_STREAM_WIDTH,
            OVERLAY_STREAM_HEIGHT,
            OverlayPosition::Top,
        );
        // Top offset rides the DPI scale alone, so the top edge doesn't move.
        assert_eq!(top_y, -195);
    }
}

/// Exhaustive transition coverage for the overlay visibility controller
/// (`OverlayPhase` × op freshness → `HideDecision`, `OverlayPhase` →
/// `ShowEffect`) plus multi-step scenario sequences that mirror the
/// controller mutations performed by `show_overlay_state`,
/// `hide_recording_overlay`, and the hide-chain end.
#[cfg(test)]
mod visibility_controller_tests {
    use super::*;

    const OP1: u64 = 1;
    const OP2: u64 = 2;

    /// A fresh controller in the state the real OVERLAY static is in after
    /// operation OP1 took ownership. Sequence tests drive the same
    /// `request_show` / `request_hide` / `settle_chain_end` methods the
    /// production show/hide paths call, so they cannot drift from them.
    fn controller() -> OverlayController {
        OverlayController {
            phase: OverlayPhase::Hidden,
            operation_id: OP1,
            want: Desired::Hidden,
            mapped_streaming: false,
        }
    }

    // ---- decide_hide: full (phase x op freshness) matrix ----

    #[test]
    fn hide_on_visible_with_current_op_starts_chain() {
        let decision = decide_hide(OverlayPhase::Visible, OP1, OP1);
        assert_eq!(decision, HideDecision::StartChain);
    }

    #[test]
    fn hide_on_hiding_with_current_op_retargets_chain() {
        let decision = decide_hide(OverlayPhase::Hiding, OP1, OP1);
        assert_eq!(decision, HideDecision::RetargetChain);
    }

    #[test]
    fn hide_on_hidden_with_current_op_is_ignored() {
        let decision = decide_hide(OverlayPhase::Hidden, OP1, OP1);
        assert_eq!(decision, HideDecision::Ignore);
    }

    /// A stale op id must lose to the phase in every phase — otherwise a late
    /// hide from a finished operation could unmap a newer session's overlay.
    #[test]
    fn stale_hide_is_ignored_in_every_phase() {
        for phase in [
            OverlayPhase::Hidden,
            OverlayPhase::Visible,
            OverlayPhase::Hiding,
        ] {
            let decision = decide_hide(phase, OP1, OP2);
            assert_eq!(decision, HideDecision::Ignore, "phase {phase:?}");
        }
    }

    // ---- decide_show: every phase ----

    #[test]
    fn show_on_hidden_applies_immediately() {
        let effect = decide_show(OverlayPhase::Hidden);
        assert_eq!(effect, ShowEffect::Immediate);
    }

    #[test]
    fn show_on_visible_applies_immediately() {
        // A state switch (recording -> streaming) while already up must not
        // wait for anything.
        let effect = decide_show(OverlayPhase::Visible);
        assert_eq!(effect, ShowEffect::Immediate);
    }

    #[test]
    fn show_on_hiding_is_deferred_to_chain_end() {
        let effect = decide_show(OverlayPhase::Hiding);
        assert_eq!(effect, ShowEffect::Deferred);
    }

    // ---- scenario sequences ----

    /// The boring common path: show, then hide; the chain end unmaps.
    #[test]
    fn normal_lifecycle_show_then_hide_settles_hidden() {
        let mut c = controller();

        let effect = c.request_show("recording", false);
        assert_eq!(effect, ShowEffect::Immediate);
        assert_eq!(c.phase, OverlayPhase::Visible);

        let decision = c.request_hide(OP1);
        assert_eq!(decision, HideDecision::StartChain);
        assert_eq!(c.phase, OverlayPhase::Hiding);
        assert_eq!(c.want, Desired::Hidden);

        let settled = c.settle_chain_end();
        assert_eq!(settled, Desired::Hidden);
        assert_eq!(c.phase, OverlayPhase::Hidden);
    }

    /// A re-trigger while the hide chain parks the surface: the show defers,
    /// the chain end re-shows instead of unmapping, and the old operation's
    /// late hide is powerless.
    #[test]
    fn new_operation_mid_chain_reshows_at_chain_end() {
        let mut c = controller();

        c.request_show("recording", false);
        let decision = c.request_hide(OP1);
        assert_eq!(decision, HideDecision::StartChain);

        // A new transcription starts mid-chain and takes ownership.
        let _ = c.begin_operation();
        let effect = c.request_show("streaming", false);
        assert_eq!(effect, ShowEffect::Deferred);
        assert_eq!(c.phase, OverlayPhase::Hiding);

        // The old operation's pipeline finishes late and tries to hide.
        let stale = c.request_hide(OP1);
        assert_eq!(stale, HideDecision::Ignore);
        assert_eq!(
            c.want,
            Desired::Visible {
                state: "streaming".to_string(),
                mic_ready: false
            }
        );

        let settled = c.settle_chain_end();
        assert_eq!(
            settled,
            Desired::Visible {
                state: "streaming".to_string(),
                mic_ready: false
            }
        );
        assert_eq!(c.phase, OverlayPhase::Visible);
    }

    /// A restart while the overlay is visible at the same surface size
    /// (streaming→streaming, hide still in flight upstream) must convert the
    /// show into a park chain: incremental damage over the mapped surface is
    /// the ghost-card hybrid. The chain end re-shows the fresh state.
    #[test]
    fn same_size_show_while_visible_parks() {
        let mut c = controller();

        c.request_show("streaming", false);
        c.mapped_streaming = true; // the surface is mapped at the streaming size
        let _ = c.begin_operation(); // the new session takes ownership
        let effect = c.request_show("streaming", true);

        assert_eq!(effect, ShowEffect::ParkShow);
        assert_eq!(c.phase, OverlayPhase::Hiding);
        assert_eq!(
            c.want,
            Desired::Visible {
                state: "streaming".to_string(),
                mic_ready: false
            }
        );

        // The park chain ends: the fresh state is applied, mapped as streaming.
        let settled = c.settle_chain_end();
        assert_eq!(
            settled,
            Desired::Visible {
                state: "streaming".to_string(),
                mic_ready: false
            }
        );
        assert_eq!(c.phase, OverlayPhase::Visible);
    }

    /// A show that changes the surface size (compact pill → streaming panel)
    /// keeps the immediate path: the resize itself forces the full repaint.
    #[test]
    fn size_changing_show_stays_immediate() {
        let mut c = controller();

        c.request_show("recording", false);
        c.mapped_streaming = false; // mapped at the compact size
        let effect = c.request_show("streaming", false);

        assert_eq!(effect, ShowEffect::Immediate);
        assert_eq!(c.phase, OverlayPhase::Visible);
    }

    /// A rapid show -> hide -> show -> hide burst on one operation must
    /// settle Hidden: the first hide starts the chain, the show re-targets
    /// `want`, the second hide overwrites it back.
    #[test]
    fn rapid_burst_settles_hidden() {
        let mut c = controller();

        c.request_show("recording", false);

        let first_hide = c.request_hide(OP1);
        assert_eq!(first_hide, HideDecision::StartChain);

        let reshow = c.request_show("streaming", false);
        assert_eq!(reshow, ShowEffect::Deferred);

        let second_hide = c.request_hide(OP1);
        assert_eq!(second_hide, HideDecision::RetargetChain);
        assert_eq!(c.phase, OverlayPhase::Hiding);
        assert_eq!(c.want, Desired::Hidden);

        let settled = c.settle_chain_end();
        assert_eq!(settled, Desired::Hidden);
        assert_eq!(c.phase, OverlayPhase::Hidden);
    }

    /// Stopping twice in a row mid-chain (double SIGUSR2 / double toggle):
    /// every extra hide re-targets the same chain; the end still unmaps.
    #[test]
    fn duplicate_hides_mid_chain_keep_hidden_target() {
        let mut c = controller();

        c.request_show("recording", false);

        let first_hide = c.request_hide(OP1);
        assert_eq!(first_hide, HideDecision::StartChain);

        let second_hide = c.request_hide(OP1);
        assert_eq!(second_hide, HideDecision::RetargetChain);

        let third_hide = c.request_hide(OP1);
        assert_eq!(third_hide, HideDecision::RetargetChain);
        assert_eq!(c.want, Desired::Hidden);

        let settled = c.settle_chain_end();
        assert_eq!(settled, Desired::Hidden);
        assert_eq!(c.phase, OverlayPhase::Hidden);
    }

    /// Switching the visible state (recording -> streaming) while the overlay
    /// is up applies immediately and keeps the phase Visible.
    #[test]
    fn state_switch_while_visible_is_immediate() {
        let mut c = controller();

        c.request_show("recording", false);
        let effect = c.request_show("streaming", false);

        assert_eq!(effect, ShowEffect::Immediate);
        assert_eq!(c.phase, OverlayPhase::Visible);
        assert_eq!(
            c.want,
            Desired::Visible {
                state: "streaming".to_string(),
                mic_ready: false
            }
        );
    }

    /// After a completed hide cycle the overlay is fully reusable: a new show
    /// applies immediately, a new hide starts a fresh chain.
    #[test]
    fn overlay_is_reusable_after_chain_completes() {
        let mut c = controller();

        c.request_show("recording", false);
        c.request_hide(OP1);
        c.settle_chain_end();
        assert_eq!(c.phase, OverlayPhase::Hidden);

        let op2 = c.begin_operation();
        let effect = c.request_show("recording", false);
        assert_eq!(effect, ShowEffect::Immediate);
        assert_eq!(c.phase, OverlayPhase::Visible);

        let decision = c.request_hide(op2);
        assert_eq!(decision, HideDecision::StartChain);

        c.settle_chain_end();
        assert_eq!(c.phase, OverlayPhase::Hidden);
    }

    /// A hide for an operation that never showed anything (e.g. recording
    /// failed to start) must not disturb a settled Hidden controller.
    #[test]
    fn hide_without_prior_show_is_a_noop() {
        let mut c = controller();

        let decision = c.request_hide(OP1);
        assert_eq!(decision, HideDecision::Ignore);
        assert_eq!(c.phase, OverlayPhase::Hidden);
        assert_eq!(c.want, Desired::Hidden);
    }

    /// If the overlay window is gone mid-chain, the controller settles back
    /// to Hidden so a later show applies immediately instead of deferring to
    /// a chain that will never end.
    #[test]
    fn gone_window_resets_controller_to_hidden() {
        let mut c = controller();

        c.request_show("recording", false);
        let decision = c.request_hide(OP1);
        assert_eq!(decision, HideDecision::StartChain);
        assert_eq!(c.phase, OverlayPhase::Hiding);

        c.reset_to_hidden();

        assert_eq!(c.phase, OverlayPhase::Hidden);
        assert_eq!(c.want, Desired::Hidden);
        let effect = c.request_show("recording", false);
        assert_eq!(effect, ShowEffect::Immediate);
    }

    // ---- microphone-readiness latch (carried inside Desired) ----

    /// A recording-ready noted behind a DEFERRED show must surface at the
    /// chain end inside the very same Desired that gets applied there.
    /// Backend half of the "show-overlay always precedes its session's
    /// recording-ready" ordering the frontend's arming reset relies on:
    /// without this, a warm microphone beats the ~200ms park and the new
    /// card sits arming forever because no further readiness event comes.
    #[test]
    fn ready_latched_by_a_deferred_show_surfaces_at_settle() {
        let mut c = controller();

        c.request_show("recording", false);
        assert_eq!(c.request_hide(OP1), HideDecision::StartChain);

        // The user immediately re-triggers: a new transcription takes
        // ownership mid-chain and its show defers to the park's end.
        let _ = c.begin_operation();
        let effect = c.request_show("streaming", false);
        assert_eq!(effect, ShowEffect::Deferred);

        // Warm microphone delivers samples while the park is still in flight.
        let withheld = c.note_mic_ready();
        assert!(withheld);

        let settled = c.settle_chain_end();
        assert_eq!(
            settled,
            Desired::Visible {
                state: "streaming".to_string(),
                mic_ready: true
            }
        );
    }

    /// Readiness with nowhere to latch (card already hidden by a retarget)
    /// must not be retained — the emitter falls back to immediate delivery
    /// and nothing stale resurfaces later.
    #[test]
    fn ready_without_a_pending_card_is_delivered_immediately() {
        let mut c = controller();

        c.request_show("recording", false);
        assert_eq!(c.request_hide(OP1), HideDecision::StartChain);
        // Second hide retargets the running chain back to Hidden: the card
        // this readiness belonged to is gone.
        assert_eq!(c.request_hide(OP1), HideDecision::RetargetChain);

        let withheld = c.note_mic_ready();
        assert!(!withheld);
        assert_eq!(c.want, Desired::Hidden);

        assert_eq!(
            c.settle_chain_end(),
            Desired::Hidden,
            "a discarded card must not replay a latched readiness"
        );
    }

    /// An immediate show never withholds delivery; readiness only rides along
    /// on the pending card as bookkeeping for a possible later deferral.
    #[test]
    fn ready_while_visible_is_emitted_normally() {
        let mut c = controller();
        c.request_show("recording", false);

        assert!(!c.note_mic_ready());
    }

    /// A mid-chain re-show fully replaces the pending desire: whatever an
    /// earlier point latched is dropped, so the next session's card starts
    /// fresh in the arming state.
    #[test]
    fn mid_chain_reshow_replaces_stale_readiness() {
        let mut c = controller();

        c.request_show("recording", false);
        // Samples arrive while Visible; bookkeeping only, never delivered late.
        assert!(!c.note_mic_ready());

        assert_eq!(c.request_hide(OP1), HideDecision::StartChain);

        // A new transcription takes over mid-chain.
        let _ = c.begin_operation();
        let effect = c.request_show("streaming", false);
        assert_eq!(effect, ShowEffect::Deferred);

        let settled = c.settle_chain_end();
        match settled {
            Desired::Visible { state, mic_ready } => {
                assert_eq!(state, "streaming");
                assert!(!mic_ready, "new session must start arming, not ready");
            }
            other => panic!("expected a Visible outcome, got {other:?}"),
        }
    }
}
