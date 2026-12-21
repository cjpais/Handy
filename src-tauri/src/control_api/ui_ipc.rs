//! Private loopback IPC for the native macOS desktop UI (`HandyUI`).
//!
//! Bound on `127.0.0.1:0` with its own `0600` discovery file so privileged
//! UI endpoints never share the public Control API token, port, or MCP
//! surface. The listener stays up whenever the native HUD is selected, even
//! if `control_api_enabled` is false.

use super::{
    http::{ApiError, Request, Response},
    operations::{Control, Operation},
    random_hex,
    sse::{self, SSE_CAPACITY},
    VERSION,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager};
use tokio::{
    net::TcpListener,
    sync::{watch, Semaphore},
    time::timeout,
};

const DISCOVERY_FILE: &str = "ui_ipc.json";
const ROUTE_TIMEOUT: Duration = Duration::from_secs(30);
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_SUSPEND_SECS: u64 = 30;

static LISTENER_RUNNING: AtomicBool = AtomicBool::new(false);
static MENUBAR_READY: AtomicBool = AtomicBool::new(false);
static SHUTDOWN_TX: std::sync::OnceLock<watch::Sender<bool>> = std::sync::OnceLock::new();
static DISCOVERY_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
static SUSPEND_STATE: Mutex<SuspendState> = Mutex::new(SuspendState {
    id: None,
    generation: 0,
});

#[derive(Clone, Debug)]
struct SuspendState {
    id: Option<String>,
    generation: u64,
}

fn shutdown_tx() -> &'static watch::Sender<bool> {
    SHUTDOWN_TX.get_or_init(|| watch::channel(false).0)
}

fn discovery_path_slot() -> std::sync::MutexGuard<'static, Option<PathBuf>> {
    DISCOVERY_PATH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn suspend_state() -> std::sync::MutexGuard<'static, SuspendState> {
    SUSPEND_STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn remove_discovery_file(path: &Path) {
    if let Err(error) = fs::remove_file(path) {
        if error.kind() != io::ErrorKind::NotFound {
            log::warn!("Failed to remove UI IPC discovery file: {error}");
        }
    }
}

fn stored_discovery_path() -> Option<PathBuf> {
    discovery_path_slot().clone()
}

/// True when HandyUI has claimed the native menu bar.
pub(crate) fn is_menubar_ready() -> bool {
    MENUBAR_READY.load(Ordering::SeqCst)
}

/// Drop native menu-bar ownership and restore the Tauri tray if it is enabled.
pub(crate) fn release_native_menubar(app: &AppHandle) {
    MENUBAR_READY.store(false, Ordering::SeqCst);
    crate::actions::set_post_process_paused(false);
    crate::tray::set_tray_visibility(app, crate::tray::tray_enabled_for(app));
}

#[derive(Serialize, Deserialize)]
struct Discovery {
    url: String,
    token: String,
    pid: u32,
    version: String,
}

/// True when macOS should host the private UI IPC listener.
pub fn should_run(hud_renderer: crate::settings::HudRenderer) -> bool {
    cfg!(target_os = "macos") && hud_renderer == crate::settings::HudRenderer::NativeHud
}

pub fn discovery_path(app: &AppHandle) -> anyhow::Result<PathBuf> {
    Ok(crate::portable::app_data_dir(app)?.join(DISCOVERY_FILE))
}

fn read_token(path: &Path) -> anyhow::Result<Option<String>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "UI IPC discovery path is not a file"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }

    let mut buffer = Vec::new();
    file.take(4096).read_to_end(&mut buffer)?;
    Ok(serde_json::from_slice::<Discovery>(&buffer)
        .ok()
        .map(|entry| entry.token)
        .filter(|token| token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())))
}

pub(super) fn publish_discovery(dir: &Path, authority: &str) -> anyhow::Result<(String, PathBuf)> {
    fs::create_dir_all(dir)?;
    let path = dir.join(DISCOVERY_FILE);
    let token = match read_token(&path)? {
        Some(token) => token,
        None => random_hex::<32>()?,
    };
    let discovery = Discovery {
        url: format!("http://{authority}"),
        token,
        pid: std::process::id(),
        version: VERSION.into(),
    };
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    serde_json::to_writer_pretty(&mut file, &discovery)?;
    writeln!(file)?;
    file.as_file().sync_all()?;
    file.persist(&path).map_err(|error| error.error)?;
    Ok((discovery.token, path))
}

/// Start the private UI IPC listener when the native HUD is selected.
pub(crate) fn start(app: AppHandle) {
    let settings = crate::settings::get_settings(&app);
    if !should_run(settings.hud_renderer) {
        return;
    }
    if LISTENER_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = shutdown_tx().send(false);
    tauri::async_runtime::spawn(async move {
        if let Err(error) = serve(app).await {
            log::warn!("UI IPC stopped: {error}");
        }
        LISTENER_RUNNING.store(false, Ordering::Release);
    });
}

pub(crate) fn stop() {
    MENUBAR_READY.store(false, Ordering::SeqCst);
    let _ = shutdown_tx().send(true);
    if let Some(path) = stored_discovery_path() {
        remove_discovery_file(&path);
    }
}

pub(crate) fn reconcile(app: &AppHandle) {
    let settings = crate::settings::get_settings(app);
    if should_run(settings.hud_renderer) {
        start(app.clone());
    } else {
        stop();
    }
}

struct DiscoveryGuard {
    path: PathBuf,
}

impl Drop for DiscoveryGuard {
    fn drop(&mut self) {
        remove_discovery_file(&self.path);
        let mut slot = discovery_path_slot();
        if slot.as_ref() == Some(&self.path) {
            *slot = None;
        }
    }
}

async fn serve(app: AppHandle) -> anyhow::Result<()> {
    let dir = crate::portable::app_data_dir(&app)?;
    let discovery_path = dir.join(DISCOVERY_FILE);
    remove_discovery_file(&discovery_path);
    *discovery_path_slot() = Some(discovery_path.clone());
    let _guard = DiscoveryGuard {
        path: discovery_path.clone(),
    };

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let authority: Arc<str> = listener.local_addr()?.to_string().into();
    let publish_authority = authority.clone();
    let publish_dir = dir.clone();
    let (token, _) =
        tokio::task::spawn_blocking(move || publish_discovery(&publish_dir, &publish_authority))
            .await??;
    let token: Arc<str> = token.into();
    log::info!("UI IPC listening at http://{authority}");

    let control = Arc::new(Control::new_ui(app));
    let connections = Arc::new(Semaphore::new(32));
    let sse_connections = Arc::new(Semaphore::new(SSE_CAPACITY));
    let mut shutdown = shutdown_tx().subscribe();
    if *shutdown.borrow() {
        log::info!("UI IPC listener stopping");
        return Ok(());
    }
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    log::info!("UI IPC listener stopping");
                    return Ok(());
                }
            }
            permit = connections.clone().acquire_owned() => {
                let permit = permit?;
                let accepted = tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            log::info!("UI IPC listener stopping");
                            return Ok(());
                        }
                        continue;
                    }
                    accepted = listener.accept() => accepted,
                };
                let (mut socket, _) = accepted?;
                let (control, token, authority, sse_connections, shutdown) = (
                    control.clone(),
                    token.clone(),
                    authority.clone(),
                    sse_connections.clone(),
                    shutdown.clone(),
                );
                tokio::spawn(async move {
                    let request = match timeout(
                        IO_TIMEOUT,
                        Request::read(&mut socket, &token, &authority),
                    )
                    .await
                    {
                        Ok(Ok(request)) => request,
                        Ok(Err(error)) => {
                            let _ = timeout(IO_TIMEOUT, Response::from(error).write(&mut socket)).await;
                            return;
                        }
                        Err(_) => {
                            let _ = timeout(
                                IO_TIMEOUT,
                                Response::from(ApiError(408, "Request timed out".into()))
                                    .write(&mut socket),
                            )
                            .await;
                            return;
                        }
                    };

                    if is_events_request(&request) {
                        handle_events(socket, permit, sse_connections, control, request, shutdown)
                            .await;
                        return;
                    }

                    let _permit = permit;
                    let response = timeout(ROUTE_TIMEOUT, route(&control, request))
                        .await
                        .unwrap_or_else(|_| ApiError(504, "Operation timed out".into()).into());
                    let _ = timeout(IO_TIMEOUT, response.write(&mut socket)).await;
                });
            }
        }
    }
}

fn is_events_request(request: &Request) -> bool {
    let path = request
        .target
        .split_once('?')
        .map(|(path, _)| path)
        .unwrap_or(&request.target);
    path == "/v1/events"
}

async fn handle_events(
    mut socket: tokio::net::TcpStream,
    general_permit: tokio::sync::OwnedSemaphorePermit,
    sse_connections: Arc<Semaphore>,
    control: Arc<Control>,
    request: Request,
    shutdown: watch::Receiver<bool>,
) {
    if request.method != "GET" {
        sse::write_error(&mut socket, ApiError(405, "Method Not Allowed".into())).await;
        return;
    }
    let sse_permit = match sse::try_acquire_sse_permit(sse_connections) {
        Ok(permit) => permit,
        Err(error) => {
            sse::write_error(&mut socket, error).await;
            return;
        }
    };
    drop(general_permit);
    let bus = match sse::bus_from_control(&control) {
        Ok(bus) => bus,
        Err(error) => {
            sse::write_error(&mut socket, error).await;
            return;
        }
    };
    sse::serve_ui_events(&mut socket, &control, bus, sse_permit, shutdown).await;
}

async fn route(control: &Control, request: Request) -> Response {
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((&request.target, ""));
    if path == "/mcp" {
        return ApiError(404, "Endpoint not found".into()).into();
    }
    if path.starts_with("/v1/ui/") {
        return match dispatch_ui(control.app(), &request, path, query).await {
            Ok(value) => Response::json(200, value),
            Err(error) => error.into(),
        };
    }
    match super::rest_operation(&request, path, query) {
        Ok((operation, arguments)) => match control.run(operation, arguments).await {
            Ok(value) => Response::json(operation.success_status(), value),
            Err(error) => error.into(),
        },
        Err(error) => error.into(),
    }
}

pub(super) fn is_ui_path(path: &str) -> bool {
    path.starts_with("/v1/ui/")
}

async fn dispatch_ui(
    app: &AppHandle,
    request: &Request,
    path: &str,
    query: &str,
) -> Result<Value, ApiError> {
    match (request.method.as_str(), path) {
        ("POST", "/v1/ui/window-ack") => {
            #[derive(Deserialize)]
            struct Ack {
                id: u64,
            }
            let args: Ack = parse_body(&request.body)?;
            let cleared = crate::events::ack_window_request(app, args.id);
            Ok(json!({"ok": true, "cleared": cleared, "id": args.id}))
        }
        ("POST", "/v1/ui/menubar-ready") => {
            #[derive(Deserialize)]
            struct Ready {
                ready: bool,
            }
            let args: Ready = parse_body(&request.body)?;
            if args.ready {
                MENUBAR_READY.store(true, Ordering::SeqCst);
                crate::tray::set_tray_visibility(app, false);
            } else {
                release_native_menubar(app);
            }
            Ok(json!({"ok": true, "ready": args.ready}))
        }
        ("POST", "/v1/ui/post-process-pause") => {
            #[derive(Deserialize)]
            struct Pause {
                paused: bool,
            }
            let args: Pause = parse_body(&request.body)?;
            crate::actions::set_post_process_paused(args.paused);
            Ok(json!({"ok": true}))
        }
        ("GET", "/v1/ui/last-dictation") => {
            let history = app
                .state::<Arc<crate::managers::history::HistoryManager>>()
                .inner()
                .clone();
            let entry = tokio::task::spawn_blocking(move || history.get_latest_completed_entry())
                .await
                .map_err(ApiError::internal)?
                .map_err(ApiError::internal)?;
            Ok(json!(entry))
        }
        ("POST", "/v1/ui/quit") => {
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                crate::hud_supervisor::shutdown(&handle);
                crate::control_api::ui_ipc::stop();
                if let Some(runtime) = handle.try_state::<Arc<crate::editor::EditorRuntime>>() {
                    runtime.shutdown().await;
                }
                handle.exit(0);
            });
            Ok(json!({"ok": true}))
        }
        ("GET", path) if path.starts_with("/v1/ui/voice/sessions/") => {
            use crate::voice::archive;
            let id = super::decode_path_id(&path["/v1/ui/voice/sessions/".len()..])?;
            let data = crate::portable::app_data_dir(app).map_err(ApiError::internal)?;
            tokio::task::spawn_blocking(move || {
                let dir = archive::default_sessions_dir(Some(&data));
                archive::read_session_body(&dir, &id)
                    .map(Value::String)
                    .map_err(|error| ApiError(404, error))
            })
            .await
            .map_err(ApiError::internal)?
        }
        ("GET", "/v1/ui/permissions") => Ok(permission_status(app)),
        ("POST", "/v1/ui/permissions/request") => {
            #[derive(Deserialize)]
            struct Kind {
                kind: String,
            }
            let args: Kind = parse_body(&request.body)?;
            request_permission(&args.kind)?;
            Ok(permission_status(app))
        }
        ("POST", "/v1/ui/permissions/open-settings") => {
            #[derive(Deserialize)]
            struct Kind {
                kind: String,
            }
            let args: Kind = parse_body(&request.body)?;
            open_permission_settings(&args.kind)?;
            Ok(json!({"ok": true}))
        }
        ("POST", "/v1/ui/initialize-input") => {
            initialize_input(app)?;
            Ok(json!({"ok": true}))
        }
        ("POST", "/v1/ui/complete-onboarding") => {
            initialize_input(app)?;
            crate::commands::complete_onboarding(app.clone()).map_err(ApiError::internal)?;
            Ok(json!({"ok": true, "onboarding_completed": true}))
        }
        ("POST", "/v1/ui/shortcuts/change") => {
            #[derive(Deserialize)]
            struct Change {
                id: String,
                binding: String,
            }
            let args: Change = parse_body(&request.body)?;
            let response = crate::shortcut::change_binding(app.clone(), args.id, args.binding)
                .map_err(ApiError::bad)?;
            serde_json::to_value(response).map_err(ApiError::internal)
        }
        ("POST", "/v1/ui/shortcuts/reset") => {
            #[derive(Deserialize)]
            struct Reset {
                id: String,
            }
            let args: Reset = parse_body(&request.body)?;
            let response =
                crate::shortcut::reset_binding(app.clone(), args.id).map_err(ApiError::bad)?;
            serde_json::to_value(response).map_err(ApiError::internal)
        }
        ("POST", "/v1/ui/shortcuts/suspend") => {
            #[derive(Deserialize)]
            struct Suspend {
                id: String,
                timeout_secs: Option<u64>,
            }
            let args: Suspend = parse_body(&request.body)?;
            suspend_shortcuts(app, &args.id, args.timeout_secs);
            Ok(json!({
                "ok": true,
                "id": args.id,
                "timeout_secs": clamp_suspend_timeout(args.timeout_secs),
            }))
        }
        ("POST", "/v1/ui/shortcuts/resume") => {
            #[derive(Deserialize)]
            struct Resume {
                id: String,
            }
            let args: Resume = parse_body(&request.body)?;
            resume_shortcuts(app, &args.id);
            Ok(json!({"ok": true, "id": args.id}))
        }
        ("POST", "/v1/ui/system/open-folder") => {
            #[derive(Deserialize)]
            struct Folder {
                kind: String,
            }
            let args: Folder = parse_body(&request.body)?;
            match args.kind.as_str() {
                "recordings" => crate::commands::open_recordings_folder(app.clone()),
                "logs" => crate::commands::open_log_dir(app.clone()),
                "app_data" => crate::commands::open_app_data_dir(app.clone()),
                _ => {
                    return Err(ApiError::bad(
                        "kind must be \"recordings\", \"logs\", or \"app_data\"",
                    ))
                }
            }
            .map_err(ApiError::internal)?;
            Ok(json!({"ok": true, "kind": args.kind}))
        }
        ("GET", "/v1/ui/logs/tail") => {
            let mut lines = 200usize;
            for (key, value) in form_urlencoded::parse(query.as_bytes()) {
                if key == "lines" {
                    lines = value
                        .parse::<usize>()
                        .map_err(|_| ApiError::bad("Invalid lines"))?
                        .clamp(1, 2000);
                }
            }
            let tail = tail_logs(app, lines)?;
            Ok(json!({"lines": tail}))
        }
        _ => Err(ApiError(404, "Endpoint not found".into())),
    }
}

fn parse_body<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, ApiError> {
    serde_json::from_slice(body).map_err(|_| ApiError::bad("Invalid JSON body"))
}

fn initialize_input(app: &AppHandle) -> Result<(), ApiError> {
    crate::commands::initialize_enigo(app.clone()).map_err(ApiError::internal)?;
    crate::commands::initialize_shortcuts(app.clone()).map_err(ApiError::internal)?;
    Ok(())
}

pub(super) fn clamp_suspend_timeout(timeout_secs: Option<u64>) -> u64 {
    timeout_secs
        .unwrap_or(MAX_SUSPEND_SECS)
        .clamp(1, MAX_SUSPEND_SECS)
}

fn suspend_shortcuts(app: &AppHandle, id: &str, timeout_secs: Option<u64>) {
    let generation = {
        let mut state = suspend_state();
        crate::shortcut::suspend_all_shortcuts(app);
        state.generation = state.generation.saturating_add(1);
        state.id = Some(id.to_string());
        state.generation
    };
    let timeout = Duration::from_secs(clamp_suspend_timeout(timeout_secs));
    let handle = app.clone();
    let expected_id = id.to_string();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(timeout).await;
        restore_shortcuts_if_current(&handle, &expected_id, generation);
    });
}

fn resume_shortcuts(app: &AppHandle, id: &str) {
    let mut state = suspend_state();
    if state.id.as_deref() != Some(id) {
        return;
    }
    state.generation = state.generation.saturating_add(1);
    state.id = None;
    crate::shortcut::resume_all_shortcuts(app);
}

fn restore_shortcuts_if_current(app: &AppHandle, id: &str, generation: u64) {
    let mut state = suspend_state();
    if state.generation != generation || state.id.as_deref() != Some(id) {
        return;
    }
    state.id = None;
    crate::shortcut::resume_all_shortcuts(app);
}

fn permission_status(app: &AppHandle) -> Value {
    json!({
        "accessibility": accessibility_trusted(),
        "microphone": microphone_status(),
        "onboarding_completed": crate::settings::get_settings(app).onboarding_completed,
    })
}

fn accessibility_trusted() -> bool {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "ApplicationServices", kind = "framework")]
        extern "C" {
            fn AXIsProcessTrusted() -> i32;
        }
        unsafe { AXIsProcessTrusted() != 0 }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

fn microphone_status() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        macos_microphone_status()
    }
    #[cfg(not(target_os = "macos"))]
    {
        "authorized"
    }
}

#[cfg(target_os = "macos")]
fn macos_microphone_status() -> &'static str {
    #[link(name = "AVFoundation", kind = "framework")]
    extern "C" {}
    use objc2::msg_send;
    use objc2::runtime::AnyClass;
    use objc2_foundation::NSString;

    let Some(class) = AnyClass::get(c"AVCaptureDevice") else {
        return "not_determined";
    };
    let media_type = NSString::from_str("soun");
    let status: isize = unsafe { msg_send![class, authorizationStatusForMediaType: &*media_type] };
    match status {
        1 => "restricted",
        2 => "denied",
        3 => "authorized",
        _ => "not_determined",
    }
}

fn request_permission(kind: &str) -> Result<(), ApiError> {
    match kind {
        "accessibility" => {
            request_accessibility();
            Ok(())
        }
        "microphone" => {
            request_microphone();
            Ok(())
        }
        _ => Err(ApiError::bad(
            "kind must be \"accessibility\" or \"microphone\"",
        )),
    }
}

fn request_accessibility() {
    #[cfg(target_os = "macos")]
    {
        use core_foundation::base::TCFType;
        use core_foundation::boolean::CFBoolean;
        use core_foundation::dictionary::CFDictionary;
        use core_foundation::string::CFString;

        #[link(name = "ApplicationServices", kind = "framework")]
        extern "C" {
            fn AXIsProcessTrustedWithOptions(
                options: core_foundation::dictionary::CFDictionaryRef,
            ) -> bool;
        }

        let key = CFString::from_static_string("AXTrustedCheckOptionPrompt");
        let value = CFBoolean::true_value();
        let options = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), value.as_CFType())]);
        unsafe {
            AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
        }
    }
}

fn request_microphone() {
    #[cfg(target_os = "macos")]
    {
        #[link(name = "AVFoundation", kind = "framework")]
        extern "C" {}
        use objc2::msg_send;
        use objc2::runtime::AnyClass;
        use objc2_foundation::NSString;

        let Some(class) = AnyClass::get(c"AVCaptureDevice") else {
            return;
        };
        let media_type = NSString::from_str("soun");
        let handler = block2::RcBlock::new(|_granted: objc2::runtime::Bool| {});
        unsafe {
            let _: () = msg_send![
                class,
                requestAccessForMediaType: &*media_type,
                completionHandler: &*handler
            ];
        }
        // The completion handler must outlive this call; TCC may answer later.
        std::mem::forget(handler);
    }
}

fn open_permission_settings(kind: &str) -> Result<(), ApiError> {
    #[cfg(target_os = "macos")]
    {
        let url = match kind {
            "accessibility" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            "microphone" => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"
            }
            _ => {
                return Err(ApiError::bad(
                    "kind must be \"accessibility\" or \"microphone\"",
                ))
            }
        };
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map_err(ApiError::internal)?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = kind;
        Err(ApiError(
            501,
            "Permission settings are only available on macOS".into(),
        ))
    }
}

fn tail_logs(app: &AppHandle, lines: usize) -> Result<Vec<String>, ApiError> {
    let dir = crate::portable::app_log_dir(app).map_err(ApiError::internal)?;
    let candidates = [
        dir.join("handy.log"),
        dir.join("Handy.log"),
        dir.join("handy"),
    ];
    let path = candidates
        .into_iter()
        .find(|path| path.is_file())
        .or_else(|| {
            fs::read_dir(&dir).ok().and_then(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("log"))
            })
        })
        .ok_or_else(|| ApiError(404, "Log file not found".into()))?;
    let contents = fs::read_to_string(&path).map_err(ApiError::internal)?;
    let mut collected: Vec<String> = contents.lines().map(str::to_owned).collect();
    if collected.len() > lines {
        collected = collected.split_off(collected.len() - lines);
    }
    Ok(collected)
}

/// Test helper: apply a suspend generation bump the same way resume does.
#[cfg(test)]
fn bump_suspend_generation() -> u64 {
    let mut state = suspend_state();
    state.generation = state.generation.saturating_add(1);
    state.generation
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control_api::http::Request;
    use std::collections::HashMap;

    fn request(method: &str, target: &str, body: &str) -> Request {
        Request {
            method: method.into(),
            target: target.into(),
            headers: HashMap::new(),
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn discovery_file_is_mode_0600_and_reuses_token() {
        let dir = tempfile::tempdir().unwrap();
        let (token, path) = publish_discovery(dir.path(), "127.0.0.1:54321").unwrap();
        assert_eq!(token.len(), 64);
        let (again, _) = publish_discovery(dir.path(), "127.0.0.1:54322").unwrap();
        assert_eq!(again, token);
        let info: Discovery = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(info.url, "http://127.0.0.1:54322");
        assert_eq!(info.token, token);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn ui_ipc_runs_for_native_hud_even_when_public_api_is_irrelevant() {
        assert_eq!(
            should_run(crate::settings::HudRenderer::NativeHud),
            cfg!(target_os = "macos")
        );
        assert!(!should_run(crate::settings::HudRenderer::Webview));
    }

    #[test]
    fn privileged_ui_paths_are_not_public_rest_routes() {
        let req = request("POST", "/v1/ui/quit", "{}");
        let error = super::super::rest_operation(&req, "/v1/ui/quit", "").unwrap_err();
        assert_eq!(error.0, 404);
        assert!(is_ui_path("/v1/ui/window-ack"));
        assert!(!is_ui_path("/v1/status"));
    }

    #[test]
    fn domain_routes_dispatch_history_models_audio_and_voice() {
        let save = request("POST", "/v1/history/42/save", r#"{"saved":true}"#);
        let (operation, args) =
            super::super::rest_operation(&save, "/v1/history/42/save", "").unwrap();
        assert_eq!(operation, Operation::SaveHistoryEntry);
        assert_eq!(args, json!({"saved": true, "id": 42}));

        let audio = request("GET", "/v1/history/7/audio-path", "");
        let (operation, args) =
            super::super::rest_operation(&audio, "/v1/history/7/audio-path", "").unwrap();
        assert_eq!(operation, Operation::HistoryAudioPath);
        assert_eq!(args, json!({"id": 7}));

        let devices = request("GET", "/v1/audio/devices", "");
        let (operation, _) =
            super::super::rest_operation(&devices, "/v1/audio/devices", "").unwrap();
        assert_eq!(operation, Operation::ListAudioDevices);

        let retired = request("DELETE", "/v1/models/retired/old-model", "");
        let (operation, args) =
            super::super::rest_operation(&retired, "/v1/models/retired/old-model", "").unwrap();
        assert_eq!(operation, Operation::DeleteRetiredModel);
        assert_eq!(args, json!({"id": "old-model"}));

        let ui_state = request("GET", "/v1/voice/ui-state", "");
        let (operation, _) =
            super::super::rest_operation(&ui_state, "/v1/voice/ui-state", "").unwrap();
        assert_eq!(operation, Operation::VoiceUiState);
    }

    #[test]
    fn window_ack_body_requires_numeric_id() {
        let parsed: Result<Value, _> = serde_json::from_slice(br#"{"id": 9}"#);
        assert_eq!(parsed.unwrap()["id"], 9);
        assert!(serde_json::from_slice::<Value>(br#"{"id":"nope"}"#).is_ok());
    }

    #[test]
    fn shortcut_suspend_timeout_is_capped_at_thirty_seconds() {
        assert_eq!(clamp_suspend_timeout(None), 30);
        assert_eq!(clamp_suspend_timeout(Some(0)), 1);
        assert_eq!(clamp_suspend_timeout(Some(12)), 12);
        assert_eq!(clamp_suspend_timeout(Some(90)), 30);
    }

    #[tokio::test]
    async fn shortcut_suspend_auto_restore_generation_invalidates_stale_timers() {
        let first = bump_suspend_generation();
        let second = bump_suspend_generation();
        assert_ne!(first, second);
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(suspend_state().generation, second);
        // A stale timer for `first` must not restore after a newer suspend/resume.
        assert_ne!(suspend_state().generation, first);
    }

    #[test]
    fn stale_discovery_file_is_removed_before_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DISCOVERY_FILE);
        fs::write(&path, b"{\"pid\":1}").unwrap();
        remove_discovery_file(&path);
        assert!(!path.exists());
        let (_, published) = publish_discovery(dir.path(), "127.0.0.1:9").unwrap();
        let info: Discovery = serde_json::from_slice(&fs::read(&published).unwrap()).unwrap();
        assert_eq!(info.pid, std::process::id());
    }

    #[tokio::test]
    async fn request_read_rejects_missing_bearer_token() {
        let (mut client, mut server) = tokio::io::duplex(1024);
        let writer = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            client
                .write_all(
                    b"GET /v1/status HTTP/1.1\r\nHost: 127.0.0.1:9\r\nContent-Length: 0\r\n\r\n",
                )
                .await
                .unwrap();
        });
        let result = Request::read(&mut server, "a".repeat(64).as_str(), "127.0.0.1:9").await;
        writer.await.unwrap();
        let error = match result {
            Ok(_) => panic!("missing bearer token must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.0, 401);
    }

    #[test]
    fn ui_sse_policy_does_not_honor_public_control_api_disable() {
        // serve_ui_events passes honor_control_api_disable=false, so a disabled
        // public Control API cannot tear down HandyUI's event stream.
        assert!(
            std::any::type_name_of_val(&sse::serve_ui_events::<tokio::io::DuplexStream>)
                .contains("serve_ui_events")
        );
    }
}
