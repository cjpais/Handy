# AGENTS.md

Guidance for AI coding assistants working in this repository (`dadg-tech/Handy`, a macOS 15+ native fork of Handy).

## Development Commands

**Prerequisites:** macOS 15+, Xcode (or Command Line Tools with Swift 6 / macOS 15 SDK; full Xcode is required for Apple Intelligence `FoundationModels`, otherwise `backend/build.rs` builds stubs), stable Rust (`rustfmt`, `clippy`), and CMake (`brew install cmake`).

```sh
# Full verification (plist lint, rustfmt, clippy, cargo test, swift test)
./scripts/check.sh

# Build signed app bundle (prefers Apple Development / Handy Local Dev; falls back to ad-hoc)
./scripts/build-macos.sh debug
open backend/target/debug/Handy.app

./scripts/build-macos.sh release

# Build, sign with Apple Development / Handy Local Dev, install to /Applications/Handy.app, and launch
./scripts/install-local.sh

# Individual checks
cargo fmt --manifest-path backend/Cargo.toml --all -- --check
cargo clippy --locked --manifest-path backend/Cargo.toml --all-targets
cargo test --locked --manifest-path backend/Cargo.toml
swift test --package-path macos-ui
```

`mise.toml` wraps these commands as `mise run setup`, `mise run dev`, `mise run check`, `mise run test`, `mise run build`, and `mise run install`.

## Architecture Overview

Handy is a **macOS 15+ native dictation and voice-assistant app** composed of two processes bundled into `Handy.app/Contents/MacOS/`:

1. **SwiftUI / AppKit Host (`macos-ui/` -> `Contents/MacOS/HandyUI`)**
   - Owns `NSApplication` lifecycle, main settings/workspace window, menu bar popover, and floating Notch/Pill recording HUD.
   - Launches `handy-engine` beside itself in `Contents/MacOS/` with `HANDY_PARENT_PID` set, and forwards headless CLI subcommands (`mcp-stdio`, `--transcribe-file`, `--list-devices`, `--list-models`, `--cancel`, `--help`, `--version`).
   - Communicates exclusively over **private authenticated UI IPC** (`ui_ipc.json`) using `ControlApiClient` (REST + SSE `/v1/events`).

2. **Rust Engine (`backend/` -> `Contents/MacOS/handy-engine`)**
   - `src/main.rs` — Dispatches isolated transcription worker, `mcp-stdio` bridge, or main engine runtime.
   - `src/lib.rs`, `src/runtime.rs`, `src/instance.rs` — Engine startup, `CFRunLoop` driver, single-instance Unix socket, logging (`~/Library/Logs/com.pais.handy/Handy.log`).
   - `src/managers/` — Core services:
     - `audio.rs` — Microphone capture (`handy-recorder`), VAD preload, CoreAudio mute handling.
     - `model.rs` (+ `model/download.rs`, `gguf_meta.rs`, `model_capabilities.rs`) — Model catalog, Hugging Face downloads, local discovery.
     - `transcription.rs` (+ `chunked.rs`, `job.rs`, `live.rs`, `live_translate.rs`, `policy.rs`, `transcription_jobs.rs`) — Speech-to-text via `transcribe-cpp` (Metal on Apple Silicon, CPU on Intel) and optional HTTP STT, isolated inside `engine_supervisor/`.
     - `history.rs` — SQLite transcription history with cursor pagination, search, retry, and audio playback paths.
   - `src/control_api/` — HTTP/SSE/MCP servers:
     - `ui_ipc.rs` — Private loopback UI IPC (`~/Library/Application Support/com.pais.handy/ui_ipc.json`, mode `0600`, PID-checked), always active regardless of `control_api_enabled`.
     - `mod.rs`, `http.rs`, `operations.rs`, `sse.rs`, `mcp.rs` — Optional public Control API + Streamable HTTP MCP server (`127.0.0.1:18423`, `control_api.json`, mode `0600`).
     - `src/mcp_stdio.rs` — Pre-engine `handy-engine mcp-stdio` bridge reading `control_api.json` dynamically.
   - `src/events.rs` — Revisioned `UiEventBus` (`UiSnapshot`, `UiEventEnvelope` broadcast channel + lock-free `MicLevel` watch channel).
   - `src/editor/` — In-process `EditorRuntime` (`runtime.rs`, `hook_pipeline.rs`, `context.rs`, `route.rs`, `glossary.rs`, `opencode.rs`, `prompts.rs`, `cache.rs`, `glasshouse_compat.rs` on `:61966`) and Keychain secrets (`src/secrets.rs`).
   - `src/voice/` — Voice Studio conversational loop (`convo.rs`, `session.rs`, `hermes_bridge.rs`, `t3_bridge.rs`, `tts.rs`, `piper.rs`, `aec.rs`, `endpointing.rs`, `plan.rs`, `tools.rs`, `watchers.rs`, `archive.rs`, `approval.rs` + `approval.json`).
   - `src/shortcut/`, `src/clipboard.rs`, `src/paste_tx/`, `src/macos_ax.rs`, `src/secure_input.rs` — Global shortcuts (`handy-keys`), clipboard/reliable paste, AXUIElement app context, secure-input detection.
   - `src/notices.rs`, `src/overlay.rs`, `src/tray.rs` — Background error notices and HUD/menu-bar state projection.

### SwiftUI Host Structure (`macos-ui/Sources/HandyUI/`)

- `HandyUIApp.swift` — Entry point (`HandyUIEntryPoint`), `LaunchOptions`, `AppRuntime`, `HandyAppDelegate`, engine supervision, SSE event wiring.
- `ControlApiClient.swift` (+ `MainWindow/ControlApiClient+Settings.swift`, `MainWindow/ControlApiClient+Voice.swift`) — Single actor/URLSession HTTP + SSE client for private UI IPC.
- `Models.swift`, `HudState.swift` — Shared wire DTOs, `UiEvent` decoding, revision-monotonic HUD state machine, `NoticeTitles`.
- `NotchPanel.swift`, `NotchHudView.swift` — Floating Notch/Pill HUD window and layout calculations.
- `MenuBarModel.swift`, `MenuBarView.swift`, `MenuBarControls.swift`, `MenuBarRecents.swift` — Menu bar popover state and UI.
- `GlassChrome.swift`, `Localization.swift` — Rose Glass styling, motion controls, and EN/RU localization (`L10n`, `AppLanguage`).
- `MainWindow/` — Settings and workspace views (`MainWindowView`, `MainWindowModel`, `MainWindowController`, `SettingsCoordinator`, `WindowRequestRouter`, `GeneralSettingsView`, `HistoryView`, `ModelsView`, `PostProcessingView`, `AutomationView`, `VoiceModeView`, `VoiceStartView`, `VoiceTranscriptView`, `VoiceSessionBrowser`, `MermaidViewer`/`MermaidDocument`/`MermaidCanvasView`, `AdvancedSettingsView`, `DebugSettingsView`, `AboutView`, `PermissionsOnboardingView`).

## Data & Runtime Paths

- App data: `~/Library/Application Support/com.pais.handy/` (settings, SQLite history, recordings, models, `ui_ipc.json`, `control_api.json`, `hooks/transcription`).
- Logs: `~/Library/Logs/com.pais.handy/Handy.log`.
- Bundled resources (`backend/resources/` -> `Contents/Resources/resources/`): feedback WAV sounds (`marimba_*.wav`, `pop_*.wav`) and checked-in Silero VAD model (`models/silero-vad-v6.2-F32.gguf`).
- Bundled app icon: `backend/icons/icon.icns` -> `Contents/Resources/icon.icns`.

## Error Notices

`notices::raise` in `backend/src/notices.rs` is the single path for reporting background failures to the HUD and Debug notices list:

1. Add a `NoticeCode` in `backend/src/notices.rs` with its `NoticeLevel` (`Error` = no output or broken core action; `Warning` = degraded output).
2. Add its English title to `NoticeTitles.englishTitle(for:)` in `macos-ui/Sources/HandyUI/Models.swift` and its Russian translation in `macos-ui/Sources/HandyUI/Localization.swift`. Keep dictation titles concise enough to fit the HUD pill.
3. Call `notices::raise(app, Notice::new(NoticeCode::..., NoticeSource::...))` in Rust (pass `with_detail` for dynamic context; never construct localized display strings in Rust).
4. Call `notices::clear` when a source next succeeds before raising any new notice for that session.

## Localization

- UI copy lives in `macos-ui/Sources/HandyUI/Localization.swift` (English source keys + Russian dictionary). Keep user-facing strings wrapped in `t(...)` and add Russian entries for new copy.
- Spoken Hermes approval alerts live in `backend/src/voice/approval.json`.

## Window and Menu Bar Behavior

- When the menu bar icon is enabled (`show_tray_icon` and no `--no-tray`), Handy runs as `.accessory` when the main window is closed and switches to `.regular` while the main window is open.
- When the menu bar icon is disabled (`--no-tray` or `show_tray_icon == false`), Handy stays `.regular` in the Dock so reopening the Dock icon restores the window.
- `--start-hidden` / `start_hidden` launches without opening the main window unless permissions onboarding is required.
- CLI flags (`--toggle-transcription`, `--toggle-post-process`, `--cancel`, `--start-hidden`, `--no-tray`, `--debug`) are runtime overrides and do not mutate persisted settings.

## Signing & TCC Notes

- `./scripts/build-macos.sh` signs `handy-engine` first, then `Handy.app` (inside-out, never `--deep`), with `--options runtime --entitlements backend/Entitlements.plist`. When `HANDY_SIGN_IDENTITY` is unset, it prefers an installed `Apple Development:` certificate (falling back to `Handy Local Dev`, then ad-hoc `-`).
- `./scripts/install-local.sh` prefers an installed `Apple Development:` certificate (falling back to `Handy Local Dev`) so macOS Microphone and Accessibility TCC grants survive rebuilds.
- Always open the signed `.app` bundle rather than executing bare binaries directly, and never kill running `mcp-stdio` bridge processes during reinstalls.
- Audio device settings (`selected_microphone`, `clamshell_microphone`, `selected_output_device`) persist device **names** (or `null` for Default), matching `AudioRecordingManager::resolve_microphone_device` and `audio_feedback::play_audio_file`.

## Code Style & Workflow

- **Rust:** Run `cargo fmt` and `cargo clippy` in `backend/`. Avoid `unwrap()` in production paths; handle errors explicitly.
- **Swift:** Swift 6 concurrency-safe (`@MainActor` / `Sendable`). Keep UI state compatible with CLT builds (avoid macros requiring full Xcode). Keep private UI IPC independent of the optional public Control API.
- **Pull Requests:** Read `.github/PULL_REQUEST_TEMPLATE.md` before opening a PR and fill out every section (leaving a clear TODO for the Human Written Description).
- **Commits:** Use conventional commit prefixes (`feat:`, `fix:`, `docs:`, `refactor:`, `chore:`) focusing on _why_.
