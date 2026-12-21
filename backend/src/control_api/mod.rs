//! Authenticated loopback control for the desktop process.
mod history_learning;
mod http;
mod mcp;
pub(crate) mod operations;
mod sse;
mod ui_ipc;

pub(crate) use ui_ipc::{start as start_ui_ipc, stop as stop_ui_ipc};

pub(crate) fn run_diarize_worker() -> i32 {
    ui_ipc::run_diarize_worker()
}

use self::http::{ApiError, Request, Response};
use crate::runtime::Backend;
use operations::{Control, Operation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    net::Ipv4Addr,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{watch, Semaphore},
    time::timeout,
};

static DISABLE_EPOCH: std::sync::OnceLock<watch::Sender<u64>> = std::sync::OnceLock::new();
static SHUTDOWN_TX: std::sync::OnceLock<watch::Sender<bool>> = std::sync::OnceLock::new();
static DISCOVERY_PATH: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

struct ListenerState {
    desired: Option<(Backend, u16)>,
    generation: u64,
    running: bool,
}

static LISTENER: std::sync::Mutex<ListenerState> = std::sync::Mutex::new(ListenerState {
    desired: None,
    generation: 0,
    running: false,
});

fn listener_state() -> std::sync::MutexGuard<'static, ListenerState> {
    LISTENER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn shutdown_tx() -> &'static watch::Sender<bool> {
    SHUTDOWN_TX.get_or_init(|| watch::channel(false).0)
}

fn disable_epoch_tx() -> &'static watch::Sender<u64> {
    DISABLE_EPOCH.get_or_init(|| watch::channel(0).0)
}

/// Wake SSE streams when `control_api_enabled` is toggled off so they cannot
/// survive a disable+re-enable cycle between keepalive ticks.
pub(crate) fn notify_control_api_disabled() {
    let tx = disable_epoch_tx();
    let next = tx.borrow().saturating_add(1);
    let _ = tx.send(next);
}

pub(super) fn subscribe_control_api_disable() -> watch::Receiver<u64> {
    disable_epoch_tx().subscribe()
}

pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");
const ROUTE_TIMEOUT: Duration = Duration::from_secs(30);
const IO_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
struct Discovery {
    url: String,
    mcp_url: String,
    token: String,
    pid: u32,
    version: String,
}

pub(super) fn random_hex<const N: usize>() -> anyhow::Result<String> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)
        .map_err(|error| anyhow::anyhow!("System randomness unavailable: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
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
        "Control API discovery path is not a file"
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

fn publish_discovery(dir: &Path, authority: &str) -> anyhow::Result<String> {
    fs::create_dir_all(dir)?;
    let path = dir.join("control_api.json");
    let token = match read_token(&path)? {
        Some(token) => token,
        None => random_hex::<32>()?,
    };
    let url = format!("http://{authority}");
    let discovery = Discovery {
        mcp_url: format!("{url}/mcp"),
        url,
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
    file.persist(path).map_err(|error| error.error)?;
    Ok(discovery.token)
}

fn configured_control_port(configured_port: u16) -> u16 {
    std::env::var("HANDY_CONTROL_PORT")
        .ok()
        .and_then(|value| match value.parse() {
            Ok(port) => Some(port),
            Err(_) => {
                log::warn!("Ignoring invalid HANDY_CONTROL_PORT");
                None
            }
        })
        .unwrap_or(configured_port)
}

fn spawn_desired_listener() {
    let (app, port, generation) = {
        let mut state = listener_state();
        if state.running {
            return;
        }
        let Some((app, port)) = state.desired.clone() else {
            return;
        };
        state.running = true;
        (app, port, state.generation)
    };
    crate::runtime::spawn(async move {
        let failed = match serve(app, port, generation).await {
            Ok(()) => false,
            Err(error) => {
                log::warn!("Control API stopped: {error}");
                true
            }
        };
        let should_restart = {
            let mut state = listener_state();
            state.running = false;
            state.desired.is_some()
        };
        if should_restart {
            if failed {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            spawn_desired_listener();
        }
    });
}

/// Start the loopback listener after the desktop managers have been registered.
pub(crate) fn start(app: Backend, configured_port: u16) {
    {
        let mut state = listener_state();
        state.generation = state.generation.wrapping_add(1);
        state.desired = Some((app, configured_control_port(configured_port)));
        shutdown_tx().send_replace(false);
    }
    spawn_desired_listener();
}

fn remove_discovery_if_stopped() {
    let state = listener_state();
    if state.desired.is_some() {
        return;
    }
    if let Some(path) = DISCOVERY_PATH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
    {
        let _ = fs::remove_file(path);
    }
}

pub(crate) fn stop() {
    let mut state = listener_state();
    state.generation = state.generation.wrapping_add(1);
    state.desired = None;
    shutdown_tx().send_replace(true);
    if let Some(path) = DISCOVERY_PATH
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
    {
        let _ = fs::remove_file(path);
    }
    drop(state);
}

pub(crate) fn restart(app: Backend, configured_port: u16) {
    stop();
    start(app, configured_port);
}

async fn bind(port: u16) -> io::Result<TcpListener> {
    match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await
        }
        bound => bound,
    }
}

pub(super) fn listener_should_stop(generation: u64) -> bool {
    let state = listener_state();
    state.desired.is_none() || state.generation != generation
}

async fn serve(app: Backend, port: u16, generation: u64) -> anyhow::Result<()> {
    let listener = bind(port).await?;
    let authority: Arc<str> = listener.local_addr()?.to_string().into();
    let dir = crate::portable::app_data_dir(&app)?;
    let publish_authority = authority.clone();
    let publish_dir = dir.clone();
    let published = tokio::task::spawn_blocking(move || {
        let state = listener_state();
        if state.desired.is_none() || state.generation != generation {
            return Ok(None);
        }
        *DISCOVERY_PATH
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some(publish_dir.join("control_api.json"));
        publish_discovery(&publish_dir, &publish_authority).map(Some)
    })
    .await??;
    let Some(token) = published else {
        log::info!("Control API listener stopping");
        return Ok(());
    };
    let token: Arc<str> = token.into();
    log::info!("Control API listening at http://{authority}");
    if listener_should_stop(generation) {
        remove_discovery_if_stopped();
        log::info!("Control API listener stopping");
        return Ok(());
    }

    let control = Arc::new(Control::new(app));
    let connections = Arc::new(Semaphore::new(32));
    let sse_connections = Arc::new(Semaphore::new(sse::SSE_CAPACITY));
    let mut shutdown = shutdown_tx().subscribe();
    if listener_should_stop(generation) {
        log::info!("Control API listener stopping");
        return Ok(());
    }
    loop {
        let permit = tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || listener_should_stop(generation) {
                    log::info!("Control API listener stopping");
                    return Ok(());
                }
                continue;
            }
            permit = connections.clone().acquire_owned() => permit?,
        };
        let accepted = tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || listener_should_stop(generation) {
                    log::info!("Control API listener stopping");
                    return Ok(());
                }
                continue;
            }
            accepted = listener.accept() => accepted,
        };
        let (mut socket, _) = accepted?;
        let (control, token, authority, sse_connections) = (
            control.clone(),
            token.clone(),
            authority.clone(),
            sse_connections.clone(),
        );
        tokio::spawn(async move {
            let request =
                match timeout(IO_TIMEOUT, Request::read(&mut socket, &token, &authority)).await {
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
            if listener_should_stop(generation) {
                let _ = timeout(
                    IO_TIMEOUT,
                    Response::from(ApiError(503, "Control API restarted".into()))
                        .write(&mut socket),
                )
                .await;
                return;
            }

            if is_events_request(&request) {
                if listener_should_stop(generation) {
                    return;
                }
                handle_events(
                    socket,
                    permit,
                    sse_connections,
                    control,
                    request,
                    generation,
                )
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
    generation: u64,
) {
    if request.method != "GET" {
        sse::write_error(&mut socket, ApiError(405, "Method Not Allowed".into())).await;
        return;
    }
    if !control.enabled() {
        sse::write_error(&mut socket, ApiError(503, "Control API disabled".into())).await;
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
    sse::serve_events(&mut socket, &control, bus, sse_permit, generation).await;
}

async fn route(control: &Control, request: Request) -> Response {
    if !control.enabled() {
        return ApiError(503, "Control API disabled".into()).into();
    }
    let (path, query) = request
        .target
        .split_once('?')
        .unwrap_or((&request.target, ""));
    if path == "/mcp" {
        if request.method != "POST" {
            return Response::empty(405);
        }
        if request
            .headers
            .get("mcp-protocol-version")
            .is_some_and(|version| !mcp::VERSIONS.contains(&version.as_str()))
        {
            return ApiError::bad("Unsupported MCP-Protocol-Version").into();
        }
        return mcp::dispatch(&request.body, |operation, arguments| {
            control.run(operation, arguments)
        })
        .await;
    }

    match rest_operation(&request, path, query) {
        Ok((operation, arguments)) => {
            if operation.requires_ui_ipc() {
                return ApiError(404, "Endpoint not found".into()).into();
            }
            match control.run(operation, arguments).await {
                Ok(value) => Response::json(operation.success_status(), value),
                Err(error) => error.into(),
            }
        }
        Err(error) => error.into(),
    }
}

fn rest_operation(
    request: &Request,
    path: &str,
    query: &str,
) -> Result<(Operation, Value), ApiError> {
    use Operation::*;
    if let Some(parsed) = domain_rest_operation(request, path, query)? {
        return Ok(parsed);
    }
    let operation = match (request.method.as_str(), path) {
        ("GET", "/v1/status") => Status,
        ("GET", "/v1/editor/status") => EditorStatus,
        ("GET", "/v1/settings") => GetSettings,
        ("PATCH", "/v1/settings") => PatchSettings,
        ("GET", "/v1/models") => ListModels,
        ("POST", "/v1/models/select") => SelectModel,
        ("POST", "/v1/models/download") => DownloadModel,
        ("GET", "/v1/dictionary") => GetDictionary,
        ("POST", "/v1/dictionary") => UpdateDictionary,
        ("GET", "/v1/prompts") => GetPrompts,
        ("GET", "/v1/active-app") => GetActiveApp,
        ("GET", "/v1/snippets") => ListSnippets,
        ("POST", "/v1/snippets") => UpsertSnippet,
        ("GET", "/v1/profiles") => ListProfiles,
        ("POST", "/v1/profiles") => UpsertProfile,
        ("GET", "/v1/replacements") => ListReplacements,
        ("POST", "/v1/replacements") => UpsertReplacement,
        ("POST", "/v1/prompts") => UpsertPrompt,
        ("GET", "/v1/history") => SearchHistory,
        ("POST", "/v1/transcribe/file") => TranscribeFile,
        ("POST", "/v1/control/toggle") => Toggle,
        ("POST", "/v1/control/cancel") => Cancel,
        ("POST", "/v1/control/reedit-last") => ReeditLast,
        ("POST", "/v1/control/open-window") => OpenWindow,
        ("POST", "/v1/voice/speak") => VoiceSpeak,
        ("POST", "/v1/voice/diagram") => VoiceDrawDiagram,
        ("POST", "/v1/voice/stop") => VoiceStop,
        ("POST", "/v1/voice/pause") => VoicePause,
        ("POST", "/v1/voice/resume") => VoiceResume,
        ("GET", "/v1/voice/status") => VoiceStatus,
        ("POST", "/v1/voice/session/start") => VoiceSessionStart,
        ("POST", "/v1/voice/session/stop") => VoiceSessionStop,
        ("GET", "/v1/voice/session/status") => VoiceSessionStatus,
        ("GET", "/v1/voice/events") => VoicePollEvents,
        ("POST", "/v1/voice/convo/start") => VoiceConvoStart,
        ("POST", "/v1/voice/convo/stop") => VoiceConvoStop,
        ("POST", "/v1/voice/convo/pause") => VoiceConvoPause,
        ("POST", "/v1/voice/convo/resume") => VoiceConvoResume,
        ("GET", "/v1/voice/convo/status") => VoiceConvoStatus,
        ("POST", "/v1/voice/convo/send") => VoiceConvoSend,
        ("GET", "/v1/voice/t3/threads") => VoiceT3Threads,
        ("GET", "/v1/voice/plan") => VoiceGetPlan,
        ("POST", "/v1/voice/sessions/search") => VoiceSearchSessions,
        ("POST", "/v1/voice/plan") => VoiceUpdatePlan,
        ("POST", "/v1/voice/delegate") => VoiceDelegateTask,
        ("GET", "/v1/voice/tasks") => VoiceListTasks,
        ("POST", "/v1/voice/tasks/cancel") => VoiceCancelTask,
        ("DELETE", path) => {
            let (operation, id) = [
                (DeletePrompt, "/v1/prompts/"),
                (DeleteSnippet, "/v1/snippets/"),
                (DeleteProfile, "/v1/profiles/"),
                (DeleteReplacement, "/v1/replacements/"),
            ]
            .into_iter()
            .find_map(|(operation, prefix)| path.strip_prefix(prefix).map(|id| (operation, id)))
            .ok_or_else(|| ApiError(404, "Endpoint not found".into()))?;
            if id.is_empty() || id.contains('/') {
                return Err(ApiError::bad("Invalid ID"));
            }
            // Form decoding treats '+' specially. Path segments preserve it.
            let encoded = format!("id={}", id.replace('+', "%2B"));
            // A literal '&' is also a valid path character.
            let encoded = encoded.replace('&', "%26");
            let id = form_urlencoded::parse(encoded.as_bytes())
                .next()
                .map(|(_, id)| id.into_owned());
            return Ok((operation, json!({"id": id})));
        }
        _ => return Err(ApiError(404, "Endpoint not found".into())),
    };
    let args = match operation {
        SearchHistory => {
            let mut args = serde_json::Map::new();
            for (key, value) in form_urlencoded::parse(query.as_bytes()) {
                let number = || ApiError::bad(format!("Invalid {key}"));
                let parsed = match key.as_ref() {
                    "cursor" | "id" => json!(value.parse::<i64>().map_err(|_| number())?),
                    "limit" => json!(value.parse::<usize>().map_err(|_| number())?),
                    "q" => json!(value),
                    _ => continue,
                };
                args.insert(key.into_owned(), parsed);
            }
            Value::Object(args)
        }
        VoicePollEvents => {
            let mut args = serde_json::Map::new();
            for (key, value) in form_urlencoded::parse(query.as_bytes()) {
                let number = || ApiError::bad(format!("Invalid {key}"));
                let parsed = match key.as_ref() {
                    "since" => json!(value.parse::<u64>().map_err(|_| number())?),
                    "limit" => json!(value.parse::<usize>().map_err(|_| number())?),
                    _ => continue,
                };
                args.insert(key.into_owned(), parsed);
            }
            Value::Object(args)
        }
        Status | EditorStatus | GetSettings | ListModels | GetDictionary | GetPrompts | Cancel
        | GetActiveApp | ListProfiles | ListReplacements | ListSnippets | ReeditLast
        | VoiceStop | VoicePause | VoiceResume | VoiceStatus | VoiceSessionStop
        | VoiceSessionStatus | VoiceConvoStop | VoiceConvoPause | VoiceConvoResume
        | VoiceConvoStatus | VoiceT3Threads | VoiceGetPlan | VoiceListTasks | ListAudioDevices
        | RescanModels | UnloadModel | ListRetiredModels | VoiceUiState | VoiceHermesHealth => {
            json!({})
        }
        VoicePlanSendT3 | VoiceListSessions | DismissNotices if request.body.is_empty() => {
            json!({})
        }
        Toggle | VoiceSessionStart | VoiceConvoStart | OpenWindow if request.body.is_empty() => {
            json!({})
        }
        Operation::PatchSettings => {
            let patch = serde_json::from_slice::<Value>(&request.body)
                .map_err(|_| ApiError::bad("Invalid JSON body"))?;
            json!({"patch": patch})
        }
        _ => {
            serde_json::from_slice(&request.body).map_err(|_| ApiError::bad("Invalid JSON body"))?
        }
    };
    Ok((operation, args))
}

fn parse_i64_id(raw: &str) -> Result<i64, ApiError> {
    raw.parse::<i64>().map_err(|_| ApiError::bad("Invalid ID"))
}

fn decode_path_id(raw: &str) -> Result<String, ApiError> {
    if raw.is_empty() || raw.contains('/') {
        return Err(ApiError::bad("Invalid ID"));
    }
    let encoded = format!("id={}", raw.replace('+', "%2B")).replace('&', "%26");
    form_urlencoded::parse(encoded.as_bytes())
        .next()
        .map(|(_, id)| id.into_owned())
        .ok_or_else(|| ApiError::bad("Invalid ID"))
}

fn domain_rest_operation(
    request: &Request,
    path: &str,
    query: &str,
) -> Result<Option<(Operation, Value)>, ApiError> {
    use Operation::*;
    let method = request.method.as_str();
    let parsed = match (method, path) {
        ("GET", "/v1/audio/devices") => Some((ListAudioDevices, json!({}))),
        ("POST", "/v1/audio/test-sound") => Some((
            PlayTestSound,
            serde_json::from_slice(&request.body)
                .map_err(|_| ApiError::bad("Invalid JSON body"))?,
        )),
        ("POST", "/v1/models/rescan") => Some((RescanModels, json!({}))),
        ("POST", "/v1/models/unload") => Some((UnloadModel, json!({}))),
        ("GET", "/v1/models/retired") => Some((ListRetiredModels, json!({}))),
        ("POST", "/v1/notices/dismiss") => Some((
            DismissNotices,
            if request.body.is_empty() {
                json!({})
            } else {
                serde_json::from_slice(&request.body)
                    .map_err(|_| ApiError::bad("Invalid JSON body"))?
            },
        )),
        ("GET", "/v1/voice/ui-state") => {
            let args = form_urlencoded::parse(query.as_bytes())
                .find(|(key, _)| key == "cursor")
                .map_or_else(|| json!({}), |(_, cursor)| json!({"cursor": cursor}));
            Some((VoiceUiState, args))
        }
        ("POST", "/v1/voice/hermes/health") => Some((VoiceHermesHealth, json!({}))),
        ("POST", "/v1/voice/approvals/respond") => Some((
            VoiceApprovalsRespond,
            serde_json::from_slice(&request.body)
                .map_err(|_| ApiError::bad("Invalid JSON body"))?,
        )),
        ("POST", "/v1/voice/plan/send-t3") => Some((
            VoicePlanSendT3,
            if request.body.is_empty() {
                json!({})
            } else {
                serde_json::from_slice(&request.body)
                    .map_err(|_| ApiError::bad("Invalid JSON body"))?
            },
        )),
        ("GET", "/v1/voice/sessions") => {
            let mut args = serde_json::Map::new();
            for (key, value) in form_urlencoded::parse(query.as_bytes()) {
                if key == "limit" {
                    args.insert(
                        "limit".into(),
                        json!(value
                            .parse::<usize>()
                            .map_err(|_| ApiError::bad("Invalid limit"))?),
                    );
                }
            }
            Some((VoiceListSessions, Value::Object(args)))
        }
        _ => None,
    };
    if parsed.is_some() {
        return Ok(parsed);
    }

    if method == "DELETE" {
        if let Some(id) = path.strip_prefix("/v1/models/retired/") {
            return Ok(Some((
                DeleteRetiredModel,
                json!({"id": decode_path_id(id)?}),
            )));
        }
        if let Some(id) = path.strip_prefix("/v1/models/") {
            if id != "retired" && !id.contains('/') {
                return Ok(Some((DeleteModel, json!({"id": decode_path_id(id)?}))));
            }
        }
        if let Some(id) = path.strip_prefix("/v1/history/") {
            if !id.contains('/') {
                return Ok(Some((DeleteHistoryEntry, json!({"id": parse_i64_id(id)?}))));
            }
        }
    }

    if let Some(rest) = path.strip_prefix("/v1/history/") {
        if let Some((id, action)) = rest.split_once('/') {
            let id = parse_i64_id(id)?;
            return match (method, action) {
                ("POST", "save") => {
                    let mut body: Value = serde_json::from_slice(&request.body)
                        .map_err(|_| ApiError::bad("Invalid JSON body"))?;
                    if let Some(object) = body.as_object_mut() {
                        object.insert("id".into(), json!(id));
                    }
                    Ok(Some((SaveHistoryEntry, body)))
                }
                ("POST", "retry") => Ok(Some((RetryHistoryEntry, json!({"id": id})))),
                ("POST", "cancel-retry") => Ok(Some((CancelHistoryRetry, json!({"id": id})))),
                ("GET", "audio-path") => Ok(Some((HistoryAudioPath, json!({"id": id})))),
                _ => Ok(None),
            };
        }
    }

    if let Some(rest) = path.strip_prefix("/v1/models/") {
        if let Some((id, action)) = rest.split_once('/') {
            if action == "cancel-download" && method == "POST" {
                return Ok(Some((
                    CancelModelDownload,
                    json!({"id": decode_path_id(id)?}),
                )));
            }
        }
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_reuses_the_token_and_updates_the_address() {
        let dir = tempfile::tempdir().unwrap();
        let token = publish_discovery(dir.path(), "127.0.0.1:18423").unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(
            publish_discovery(dir.path(), "127.0.0.1:18424").unwrap(),
            token
        );
        let path = dir.path().join("control_api.json");
        let info: Discovery = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(info.mcp_url, "http://127.0.0.1:18424/mcp");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn rest_preserves_patch_and_decodes_history_query_and_prompt_id() {
        let mut request = Request {
            method: "PATCH".into(),
            target: "/v1/settings".into(),
            headers: Default::default(),
            body: br#"{"debug_mode":true}"#.to_vec(),
        };
        let (operation, args) = rest_operation(&request, "/v1/settings", "").unwrap();
        assert_eq!(operation, Operation::PatchSettings);
        assert_eq!(args, json!({"patch":{"debug_mode":true}}));
        request.method = "GET".into();
        let (operation, args) =
            rest_operation(&request, "/v1/history", "limit=3&cursor=42&q=a+b%2Bc").unwrap();
        assert_eq!(operation, Operation::SearchHistory);
        assert_eq!(args, json!({"limit":3,"cursor":42,"q":"a b+c"}));
        let (_, args) = rest_operation(&request, "/v1/history", "id=-12").unwrap();
        assert_eq!(args, json!({"id": -12}));
        request.method = "DELETE".into();
        let (operation, args) = rest_operation(&request, "/v1/prompts/a+b%2Fc&d", "").unwrap();
        assert_eq!(operation, Operation::DeletePrompt);
        assert_eq!(args, json!({"id":"a+b/c&d"}));

        request.method = "POST".into();
        request.body = r#"{"text":"Привет","interrupt":true}"#.as_bytes().to_vec();
        let (operation, args) = rest_operation(&request, "/v1/voice/speak", "").unwrap();
        assert_eq!(operation, Operation::VoiceSpeak);
        assert_eq!(args, json!({"text":"Привет","interrupt":true}));

        let diagram = json!({"id":"example","title":"Flow","mermaid":"flowchart LR; A --> B"});
        request.body = serde_json::to_vec(&diagram).unwrap();
        let (operation, args) = rest_operation(&request, "/v1/voice/diagram", "").unwrap();
        assert_eq!(operation, Operation::VoiceDrawDiagram);
        assert_eq!(args, diagram);

        let search = json!({"query":"Mermaid plan","limit":3});
        request.body = serde_json::to_vec(&search).unwrap();
        let (operation, args) = rest_operation(&request, "/v1/voice/sessions/search", "").unwrap();
        assert_eq!(operation, Operation::VoiceSearchSessions);
        assert_eq!(args, search);

        request.body.clear();
        for (method, path, expected_op) in [
            ("POST", "/v1/voice/stop", Operation::VoiceStop),
            ("POST", "/v1/voice/pause", Operation::VoicePause),
            ("POST", "/v1/voice/resume", Operation::VoiceResume),
            ("GET", "/v1/voice/status", Operation::VoiceStatus),
            (
                "POST",
                "/v1/voice/session/start",
                Operation::VoiceSessionStart,
            ),
            (
                "POST",
                "/v1/voice/session/stop",
                Operation::VoiceSessionStop,
            ),
            (
                "GET",
                "/v1/voice/session/status",
                Operation::VoiceSessionStatus,
            ),
        ] {
            request.method = method.into();
            let (op, empty_args) = rest_operation(&request, path, "").unwrap();
            assert_eq!(op, expected_op);
            assert_eq!(empty_args, json!({}));
        }

        request.method = "GET".into();
        let (op, poll_args) =
            rest_operation(&request, "/v1/voice/events", "since=7&limit=25").unwrap();
        assert_eq!(op, Operation::VoicePollEvents);
        assert_eq!(poll_args, json!({"since":7,"limit":25}));
    }

    #[tokio::test]
    async fn snippets_round_trip_between_rest_and_mcp() {
        let mut settings = crate::settings::AppSettings::default();
        let snippet = json!({"id": "docs/url", "trigger": "docs link", "expansion": "https://example.com/$1\n"});
        for (method, path, tool, operation, args, expected) in [
            (
                "GET",
                "/v1/snippets",
                "handy_list_snippets",
                Operation::ListSnippets,
                json!({}),
                json!([]),
            ),
            (
                "POST",
                "/v1/snippets",
                "handy_upsert_snippet",
                Operation::UpsertSnippet,
                snippet.clone(),
                json!({"id": "docs/url", "trigger": "docs link", "expansion": "https://example.com/$1\n", "enabled": true}),
            ),
            (
                "GET",
                "/v1/snippets",
                "handy_list_snippets",
                Operation::ListSnippets,
                json!({}),
                json!([{"id": "docs/url", "trigger": "docs link", "expansion": "https://example.com/$1\n", "enabled": true}]),
            ),
            (
                "DELETE",
                "/v1/snippets/docs%2Furl",
                "handy_delete_snippet",
                Operation::DeleteSnippet,
                json!({"id": "docs/url"}),
                json!([]),
            ),
        ] {
            let request = Request {
                method: method.into(),
                target: path.into(),
                headers: Default::default(),
                body: if method == "POST" {
                    serde_json::to_vec(&args).unwrap()
                } else {
                    Vec::new()
                },
            };
            let (rest_op, rest_args) = rest_operation(&request, path, "").unwrap();
            assert_eq!(rest_op, operation);
            assert_eq!(rest_args, args);

            let body = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}});
            let response =
                mcp::dispatch(&serde_json::to_vec(&body).unwrap(), |mcp_op, mcp_args| {
                    assert_eq!(mcp_op, rest_op);
                    assert_eq!(mcp_args, rest_args);
                    let result = if mcp_op == Operation::ListSnippets {
                        operations::list_snippets(&settings)
                    } else {
                        operations::update_automation_item(&mut settings, mcp_op, mcp_args)
                    };
                    std::future::ready(result)
                })
                .await
                .body
                .unwrap();
            let text = response["result"]["content"][0]["text"].as_str().unwrap();
            assert_eq!(serde_json::from_str::<Value>(text).unwrap(), expected);
        }
        assert!(settings.voice_snippets.is_empty());
    }

    #[test]
    fn rest_routes_profile_replacement_and_toggle_operations() {
        for (method, path, body, operation, expected) in [
            (
                "GET",
                "/v1/active-app",
                "",
                Operation::GetActiveApp,
                json!({}),
            ),
            (
                "GET",
                "/v1/profiles",
                "",
                Operation::ListProfiles,
                json!({}),
            ),
            (
                "POST",
                "/v1/profiles",
                r#"{"id":"a","name":"Editor"}"#,
                Operation::UpsertProfile,
                json!({"id":"a","name":"Editor"}),
            ),
            (
                "DELETE",
                "/v1/profiles/a%2Fb",
                "",
                Operation::DeleteProfile,
                json!({"id":"a/b"}),
            ),
            (
                "GET",
                "/v1/replacements",
                "",
                Operation::ListReplacements,
                json!({}),
            ),
            (
                "POST",
                "/v1/replacements",
                r#"{"id":"a","pattern":"x","replacement":"y"}"#,
                Operation::UpsertReplacement,
                json!({"id":"a","pattern":"x","replacement":"y"}),
            ),
            (
                "DELETE",
                "/v1/replacements/a+b",
                "",
                Operation::DeleteReplacement,
                json!({"id":"a+b"}),
            ),
            (
                "POST",
                "/v1/control/toggle",
                "",
                Operation::Toggle,
                json!({}),
            ),
            (
                "POST",
                "/v1/control/reedit-last",
                "",
                Operation::ReeditLast,
                json!({}),
            ),
            (
                "POST",
                "/v1/voice/convo/pause",
                "",
                Operation::VoiceConvoPause,
                json!({}),
            ),
            (
                "POST",
                "/v1/voice/convo/resume",
                "",
                Operation::VoiceConvoResume,
                json!({}),
            ),
            (
                "POST",
                "/v1/control/open-window",
                "",
                Operation::OpenWindow,
                json!({}),
            ),
            (
                "POST",
                "/v1/control/open-window",
                r#"{"target":"voice-canvas"}"#,
                Operation::OpenWindow,
                json!({"target":"voice-canvas"}),
            ),
            (
                "GET",
                "/v1/audio/devices",
                "",
                Operation::ListAudioDevices,
                json!({}),
            ),
            (
                "POST",
                "/v1/models/rescan",
                "",
                Operation::RescanModels,
                json!({}),
            ),
            (
                "GET",
                "/v1/voice/ui-state",
                "",
                Operation::VoiceUiState,
                json!({}),
            ),
            (
                "POST",
                "/v1/history/9/retry",
                "",
                Operation::RetryHistoryEntry,
                json!({"id": 9}),
            ),
            (
                "POST",
                "/v1/control/toggle",
                r#"{"mode":"edit_selection"}"#,
                Operation::Toggle,
                json!({"mode":"edit_selection"}),
            ),
        ] {
            let request = Request {
                method: method.into(),
                target: path.into(),
                headers: Default::default(),
                body: body.as_bytes().to_vec(),
            };
            assert_eq!(
                rest_operation(&request, path, "").unwrap(),
                (operation, expected)
            );
        }
    }

    #[test]
    fn voice_state_accepts_an_incremental_cursor() {
        let request = Request {
            method: "GET".into(),
            target: "/v1/voice/ui-state?cursor=1.2.3.4".into(),
            headers: Default::default(),
            body: vec![],
        };
        assert_eq!(
            rest_operation(&request, "/v1/voice/ui-state", "cursor=1.2.3.4").unwrap(),
            (Operation::VoiceUiState, json!({"cursor": "1.2.3.4"}))
        );
    }

    #[test]
    fn public_rest_hides_ui_only_operations() {
        for (method, path, body) in [
            (
                "POST",
                "/v1/voice/approvals/respond",
                r#"{"task_id":"t","approval_id":"a","decision":"once"}"#,
            ),
            ("POST", "/v1/voice/plan/send-t3", "{}"),
            ("DELETE", "/v1/history/7", ""),
            ("GET", "/v1/history/7/audio-path", ""),
            ("DELETE", "/v1/models/tiny", ""),
            ("DELETE", "/v1/models/retired/old-model", ""),
        ] {
            let request = Request {
                method: method.into(),
                target: path.into(),
                headers: Default::default(),
                body: body.as_bytes().to_vec(),
            };
            let (operation, _) = rest_operation(&request, path, "").unwrap();
            assert!(
                operation.requires_ui_ipc(),
                "{method} {path} must stay on private UI IPC"
            );
        }
        let status = Request {
            method: "GET".into(),
            target: "/v1/status".into(),
            headers: Default::default(),
            body: vec![],
        };
        assert!(!rest_operation(&status, "/v1/status", "")
            .unwrap()
            .0
            .requires_ui_ipc());
    }

    #[tokio::test]
    async fn occupied_port_falls_back_to_another_loopback_port() {
        let occupied = bind(0).await.unwrap();
        let port = occupied.local_addr().unwrap().port();
        let fallback = bind(port).await.unwrap().local_addr().unwrap();
        assert_eq!(fallback.ip(), Ipv4Addr::LOCALHOST);
        assert_ne!(fallback.port(), port);
    }
}
