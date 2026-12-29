# TinyASR Integration into Custom Handy Build — Design

**Date:** 2026-12-30
**Target Repo:** `/Users/soroushmbabaei/Projects/Handy-tinyasr/Handy` (fork/local build of `cjpais/Handy` v0.10.3)
**Upstream Dependency:** `/Users/soroushmbabaei/Projects/Handy-tinyasr/tinyasr` (`dkaraush/tinyasr`, commit `c2e03f26442ab2e4b9e14c3919a85eede2f86d84`)
**Host:** macOS 27.3.1, Apple M5 (`arm64`), 24 GB RAM

## Intent and Why

The user wants to run Telegram's open-source **TinyASR** models (`TelegramMessenger/TinyASR` / `dkaraush/tinyasr`) inside **Handy** while keeping **all** existing Handy features intact: global shortcuts, live streaming preview overlay, long-form handling, file transcription, re-transcribing history entries, custom words, filler-word removal, LLM post-processing, clipboard/paste, tray menu model switching, idle unloading, and cancellation.

Upstream Handy v0.10.3 only runs `transcribe-cpp` (GGML/GGUF) models and cannot load TinyASR's INT4 Zipformer/Transducer `.tzf` / `.tzf.gz` packs. Because both projects are Rust and Handy isolates inference behind its `engine_supervisor` worker process, embedding `tinyasr` directly inside Handy's worker gives full feature parity with minimal surface-area changes.

## Goals

1. **Full Handy feature parity** for TinyASR models:
   - Live streaming preview overlay (committed + tentative text via `tinyasr::Session`)
   - Batch transcription for finished recordings, file transcription (`--transcribe-file` / UI), and history re-transcription (via `tinyasr::Transcription`)
   - Long-form audio handled natively in constant RAM (`supports_long_form: true`)
   - Spoken language auto-detection for multilingual packs via **`tinylid`** (`tinyasr::lid::Model`)
   - Custom words via TinyASR's native phrase biasing (`set_context_phrases` with `DEFAULT_CONTEXT_SCORE`)
   - Optional paragraph / line-break formatting via **`tinypar`** (`tinypar.tpar`) when present
   - Model discovery, rescanning, switching (UI & tray), deletion (including cached decompressed files), idle unloading, immediate unloading, and process-level cancellation
2. **Keep existing `.gguf` / legacy `.bin` Handy models working unchanged** via `transcribe-cpp`.
3. **Install the requested language packs** covering Persian, English, Korean, Italian, and Spanish:
   - `en-fa.tzf` (English + Persian — multilingual)
   - `fa.tzf` (Persian standalone)
   - `en-es-it-pt.tzf` (English + Spanish + Italian + Portuguese — multilingual)
   - `ko.tzf` (Korean standalone)
   - Support assets in `models/tinyasr/`: `silero_vad.onnx`, `tinylid.bin`, `tinypar.tpar`
4. **Support both `.tzf` and `.tzf.gz` drop-ins** placed in Handy's models directory (`~/Library/Application Support/com.pais.handy/models/`).
5. **Prevent upstream auto-updates from overwriting the custom build.**

## Non-Goals

- Building an in-app Hugging Face downloader/browser UI for TinyASR packs (user manages packs as files in `models/`, and the requested 4 packs are installed during setup).
- Modifying `dkaraush/tinyasr` internals beyond consuming it as a Rust path dependency (unless a genuine compile/API issue requires a minimal fix).
- Upstream PR submission to `cjpais/Handy` or maintaining clean rebases against future upstream releases (the user explicitly stated they do not care about the update sequence).
- Cross-platform packaging/testing for Windows/Linux (build and verify on this Apple Silicon Mac).
- Modifying Handy's `transcribe-cpp` GPU/Metal paths or VoxLingua107 detector used by GGUF models.

## Anti-Goals

- Breaking any existing Handy feature (hotkeys, paste, history, LLM post-processing, GGUF models, overlay).
- Letting an upstream Handy auto-update silently replace the custom app bundle.
- Duplicating transcription pipelines or creating a parallel manager outside `engine_supervisor` (which would drift on cancel/unload/history/file-transcription).
- Loading Metal/GPU drivers when running a CPU-only TinyASR worker.
- Polluting the Handy model picker with auxiliary TinyASR files (`silero_vad.onnx`, `tinylid.bin`, `tinypar.tpar`).
- Holding a raw `.tzf.gz` copy in RAM alongside the packed model when loading.

## Constraints

- **TinyASR single-language contract:** `tinyasr::Session::new` and `tinyasr::Transcription::new` accept **exactly one language** at creation time; passing `""`, a list, or an unsupported code returns an error. Spoken language identification (`tinylid`) must select one language from `Models::langs()` before creating a `Session` or `Transcription`.
- **TinyASR input format:** `Models::load_file` expects an uncompressed `.tzf` (TZF1–TZF7) plus `silero_vad.onnx` (v5 or v6). Audio is 16 kHz mono `f32` in `[-1, 1]`, matching Handy's pipeline.
- **License:** `dkaraush/tinyasr` is Apache-2.0 with an app-store exception — fine for a personal local build; do not redistribute on app stores.
- **Toolchain on host:** `rustc`/`cargo` 1.99.1, `bun` 1.5.0, `xcodebuild` present; **`cmake` is missing** and must be installed (`brew install cmake`) to build `transcribe-cpp` and `opusic-sys` (libopus).
- **Required dev asset:** Handy's `src-tauri/resources/models/silero-vad-v6.2-F32.gguf` must be downloaded for building/running Handy.
- **Bundle & data safety:** Keep `identifier: "com.pais.handy"` so existing settings, shortcuts, history, and `~/Library/Application Support/com.pais.handy/models/` are shared seamlessly — back up `/Applications/Handy.app` before replacing it, and disable the updater cleanly (`createUpdaterArtifacts: false`, remove updater endpoint / force-disable update checks at runtime).

## Approaches Considered

1. **Minimal backend (stop-and-transcribe only):** Embed `tinyasr` and invoke `tinyasr::Transcription` only after recording ends. Smaller diff and easier to rebase, *rejected* because it omits live streaming preview — the user explicitly wants all Handy features present.
2. **Separate parallel `TinyAsrManager` outside `engine_supervisor`:** Dispatch in `TranscriptionManager` between `EngineSupervisor` and a second manager. *Rejected* because it duplicates cancellation, unloading, memory trimming, worker lifecycle, and stream routing logic.
3. **Full integration inside `engine_supervisor` worker (selected):** Embed `tinyasr` as a Rust crate dependency and dispatch between `transcribe-cpp` and `tinyasr` inside `engine_supervisor/worker.rs` (`ActiveSession`). Reuses 100% of Handy's recording, streaming overlay, batch/file/history pipelines, cancellation, idle unload, custom words, post-processing, and tray switching. User explicitly chose full feature parity and is unconcerned with upstream rebase churn.

## Architecture & Design

### 1. Dependency Wiring (`src-tauri/Cargo.toml`)

- Add `tinyasr = { path = "../../tinyasr" }` (default `std` feature, no `c-api` needed — pure Rust API).
- Add `flate2 = "1"` (already resolved in `Cargo.lock`) for streaming `.tzf.gz` decompression.

### 2. Helper Module: `src-tauri/src/tinyasr_backend.rs`

Owns all TinyASR-specific logic so edits to existing Handy files stay minimal and surgical:

- **Path recognition:** `is_tinyasr_path(path: &Path) -> bool` matches `.tzf` and `.tzf.gz` (case-sensitive lowercase, consistent with Handy's `.gguf`/`.bin` checks).
- **Support asset layout** under `<models_dir>/tinyasr/`:
  - `silero_vad.onnx` (required)
  - `tinylid.bin` (optional; enables auto spoken-language ID on multilingual packs)
  - `tinypar.tpar` (optional; enables paragraph/line-break formatting via `Models::set_para_file`)
  - `.cache/` (stores decompressed `<stem>.tzf` when a user drops in a `.tzf.gz` file; keyed by filename + size/mtime or overwritten if source `.tzf.gz` is newer)
  - Locate `<models_dir>` from the model file path (`path.parent().join("tinyasr")`) so the worker needs no extra env vars.
- **Fast header probe:** `probe_tinyasr_metadata(path: &Path) -> Result<TinyAsrMeta>`
  - Reads the TZF1–TZF7 magic, `cfg` map, and (for TZF3+) `text` map from the start of the `.tzf` file (or via `flate2::read::GzDecoder` stopping immediately after the `text` map for `.tzf.gz`, never decompressing tensor weights during discovery).
  - Extracts language codes (check exact `text` key format in `tinyasr/src/model.rs`, e.g., `langs` / `lang.K.code`).
  - Returns `TinyAsrMeta { languages: Vec<String> }`.
- **Decompression helper:** `ensure_uncompressed_tzf(path: &Path, cache_dir: &Path) -> Result<PathBuf>`
  - Returns `path` directly for `.tzf`.
  - For `.tzf.gz`, atomically gunzips to `cache_dir/<stem>.tzf` (via temp file + rename) if missing or older than source, then returns the cached path so `Models::load_file` streams tensors with low RAM and instant reloads.
- **Cache cleanup helper:** `remove_cached_tzf(models_dir: &Path, filename: &str)` called on `ModelManager::delete_model` when deleting a `.tzf.gz`.
- **Word joining helper:** `join_words(words: &[tinyasr::Word]) -> String`
  - Concatenates `word.text` with no leading space when the output is empty or `word.join` is `true`, otherwise separates with `" "`.
  - Note: For `Event::Commit(words)` appended incrementally to an existing `committed` string, track whether `committed` is non-empty and prepend `" "` iff `!first.join` (preserving `join` boundaries across commits).
  - Wait: check if `tinyasr::Word` trailing punctuation / spacing works identically with `file.rs` vs `session.rs`; verify with unit tests covering English, Persian (RTL), Korean, and `join: true` characters.
- **`TinyAsrSession`:** Holds `Arc<tinyasr::Models>` (configured with `set_threads(4)` or sensible default — builder can verify optimal thread count on Apple M5 or `std::thread::available_parallelism` capped sensibly), optional `tinyasr::lid::Model` (with `silero_vad.onnx` bound via `set_vad`), and `languages: Vec<String>`.
  - **Capabilities (`LoadedInfo`):**
    - `arch: "tinyasr"`, `variant: "int4"` (or `"tzf"`), `backend: "cpu"`, `device: "CPU"`, `device_uuid: None`, `on_gpu: false`
    - `supports_streaming: true`
    - `supports_translate: false`
    - `supports_language_detect`: `true` if `languages.len() == 1` OR `tinylid.bin` is loaded; `false` otherwise
    - `languages`: extracted from `models.langs()`
    - `supports_initial_prompt: false`
    - `supports_long_form: true`
    - `supports_vocabulary: true` (mapped to `set_context_phrases`)
  - **Language resolution:**
    - Explicit `run.language` matching one of `models.langs()` -> use it directly.
    - Single-language model (`languages.len() == 1`) -> use `languages[0]`.
    - Multilingual model with `run.language == None` ("auto"):
      - Compute `candidates`: when `candidate_languages` is provided and overlaps `models.langs()`, restrict `tinylid` to that intersection (e.g., excluding Portuguese `pt` from `en-es-it-pt.tzf` when the user's `spoken_languages` excludes `pt`); otherwise fall back to all `models.langs()`.
      - If `tinylid` is loaded -> call `lid.detect(audio, &candidate_refs)` to pick the single language; fall back to `en` if present in `candidates` else `candidates[0]`.
      - If `tinylid` is not loaded -> fall back to `en` if present in `candidates` else `candidates[0]`.
  - **Batch run (`run(&mut self, pcm: &[f32], options: &RunOptions, candidate_languages: Option<&[String]>) -> Result<Transcript, String>`):**
    - Resolve language (running `tinylid` with `candidate_languages` if auto & multilingual).
    - Create `tinyasr::Transcription::new(&self.models, &lang, tinyasr::DEFAULT_BEAM)`.
    - If `!options.vocabulary.is_empty()`, call `set_context_phrases(&refs, tinyasr::DEFAULT_CONTEXT_SCORE)`.
    - Call `push(pcm)`, `finish()`, collect all `Vec<Word>` yielded by the iterator, join with `join_words`.
    - Return `Transcript` with `text`, `language: Some(lang)` (matching `transcribe-cpp` convention — verify exact `Transcript` struct fields!).
  - **Streaming session (`TinyAsrStream`):**
    - If language is already known (explicit or single-language): immediately create `tinyasr::Session::new(&models, &lang, Options::default())`, apply `set_context_phrases` if vocabulary is non-empty, and feed incoming audio directly.
    - If language is `"auto"` on a multilingual pack with `tinylid` loaded:
      - Buffer incoming audio until `tinylid`'s VAD (`lid.speech(&buffer)`) yields at least ~0.8 s (12,800 samples) of speech (or total buffered reaches 2.5 s while speech exists — capped at ~4 s so detection never stalls forever on noisy rooms).
      - Run `lid.detect(&buffer, &candidate_refs)` (~15 ms on M5), create `tinyasr::Session::new(&models, &lang, Options::default())`, apply `set_context_phrases`, replay the entire buffered PCM through `session.push(&buffer)` so zero opening words are lost, and continue streaming normally!
      - If `finalize` arrives before detection triggered: run `lid.detect` on whatever was buffered (falling back to `en` / `candidates[0]`), create `Session`, push buffer, and call `session.finish()`.
    - Event mapping in `apply_events(events)`:
      - `Event::Commit(words)` -> append words to `self.committed` (also keep raw committed `Vec<Word>` only if needed; string append respecting `join` handles normal commits cleanly), mark `committed_changed = true`.
      - `Event::Replace(words)` -> overwrite `self.committed = join_words(&words)`, mark `committed_changed = true`.
      - `Event::Partial { open, tail }` -> `self.tentative = join_words(&open_plus_tail)`, mark `tentative_changed = true`.
      - Track `input_received_ms`, `audio_committed_ms`, `buffered_ms`, and monotonically incrementing `revision` for `StreamUpdate` so `StreamPerf` logs stay accurate.
    - Return `StreamText` with `committed`, `tentative`, and `full` (combined committed + tentative). Verify exact field names of `transcribe_cpp::StreamText` and `StreamUpdate` at build time.
    - On `finalize(want_language)`: call `session.finish()`, apply final events (so `tinypar`'s `Event::Replace` wins if present), set `tentative = ""`, return `(update, text, language)` where `language` is `Some(detected_lang)` when `want_language` is true.

### 3. Worker, Protocol & Supervisor Integration (`src-tauri/src/engine_supervisor/`)

- **`protocol.rs`:**
  - Add `#[serde(default)] candidate_languages: Option<Vec<String>>` to `Request::Run` and `Request::StreamBegin` so `TranscriptionManager` can forward Handy's `spoken_languages` preference (when non-empty) to `tinylid` on multilingual TinyASR packs. Ignored by `transcribe-cpp`.
- **`supervisor.rs`:**
  - In `LoadSpec::cpu_only(&self)`: return `true` when `self.backend == Backend::Cpu || crate::tinyasr_backend::is_tinyasr_path(&self.path)`.
  - That guarantees TinyASR workers always spawn with `--cpu-only`, skipping `transcribe-cpp` GPU/Metal initialization completely (instant worker startup, no shader compilation).
  - Thread `candidate_languages: Option<Vec<String>>` through `transcribe_since` / `start_stream` (or a small `TranscribeParams` / optional parameter, leaving existing call sites concise).
- **`worker.rs`:**
  - Replace `Option<(Session, LoadedInfo)>` with `Option<(ActiveSession, LoadedInfo)>` where `enum ActiveSession { TranscribeCpp(Session), TinyAsr(TinyAsrSession) }`.
  - On `Request::Load { path, backend, device }`:
    - Drop previous `ActiveSession` first (never hold two models at once).
    - If `is_tinyasr_path(&path)` -> call `TinyAsrSession::load(&path)`.
    - Otherwise -> call existing `transcribe-cpp` `load(&path, backend, device)`.
  - Keep `init_backends_with(CPU)` for `--cpu-only` workers (no Metal/GPU driver runs, negligible cost) so a single worker binary handles both CPU GGUF and TinyASR cleanly.
  - Handle `Request::Run` and `Request::StreamBegin` uniformly via `ActiveSession`, sharing `serve_stream` (abstracting a small `ActiveStream<'a>` enum with `feed`, `text`, `finalize`, `reset`).
  - `cancel`, `unload`, timeouts, and `trim_freed_memory` all work unchanged!

### 3b. Whole-File Background Jobs & Newline Preservation (TinyASR Only)

- **UI file transcription & history re-transcription (`src-tauri/src/managers/transcription/job.rs`):**
  - Decided by user: when `info.arch == "tinyasr"`, bypass `transcribe_in_chunks`'s ~30 s VAD chunker and send the full audio buffer in a single `run_batch` call (emitting `control.progress(0, total)` before and `control.progress(total, total)` after, checking `control.proceed()` before starting and retrying on `EngineError::Cancelled` up to `MAX_CHUNK_ATTEMPTS` just like chunks). This preserves `tinypar`'s true full-context paragraph breaks, avoids forcing `\n\n` at arbitrary chunk boundaries, and runs `tinylid` once for the entire file.
  - Note: single-frame IPC limit in `protocol.rs` is 1 GiB (~4.6 hours of 16 kHz mono `f32` PCM); files exceeding it return a clean error from `encode_message`.
  - Existing `transcribe-cpp` (GGUF) models keep the exact existing `transcribe_in_chunks` path unchanged.
- **Preserving `tinypar` paragraph breaks (`src-tauri/src/audio_toolkit/text.rs` & `transcription.rs`):**
  - Engineering call: add `normalize_transcription_output_preserving_newlines(text: &str) -> String` (or a `preserve_newlines: bool` parameter) that runs `collapse_stutters` and multi-space collapsing **per line** while collapsing 3+ consecutive newlines to `\n\n` and trimming each line/ends — keeping `\n` and `\n\n` intact.
  - Gate it strictly on `info.arch == "tinyasr"` via `RunSetup::preserve_newlines` -> `post_process_transcription_text`. GGUF models continue calling `normalize_transcription_output` with identical behavior.

### 4. Model Discovery, Capabilities & Deletion (`src-tauri/src/managers/model.rs`)

- Extend `discover_custom_transcribe_models` to accept `.tzf` and `.tzf.gz` in addition to `.bin` and `.gguf`:
  - Derive `model_id` by stripping `.tzf.gz` (checked *before* `.tzf` and `.bin`!) or `.tzf`.
  - Probe languages via `tinyasr_backend::probe_tinyasr_metadata(&path)`.
  - Check whether `<models_dir>/tinyasr/tinylid.bin` exists to set `supports_language_detection`: `meta.languages.len() == 1 || tinylid_exists` (or wait: check `language_detection::policy`! If `supports_language_detection: true`, Handy's `Auto` mode returns `Plan::Native` — which routes directly into the worker's `tinylid` instead of asking the user to download VoxLingua107! And if `tinylid.bin` is missing on a multilingual pack, `supports_language_detection: false` surfaces Handy's normal behavior cleanly).
  - Set `supports_streaming: true`, `supports_translation: false`, `supports_language_selection: meta.languages.len() > 1`, `supported_languages: meta.languages`, `is_custom: true`, `source: ModelSource::Local`.
  - Add a clean description, e.g. `"TinyASR (INT4 Zipformer)"`.
  - Keep `silero_vad.onnx`, `tinylid.bin`, `tinypar.tpar` inside `<models_dir>/tinyasr/` (subdirectory is already ignored by the scanner).
- In `ModelManager::delete_model`: if the deleted filename ends in `.tzf.gz`, also remove its cached file in `<models_dir>/tinyasr/.cache/`.
- **Important check in `language_detection::plan_for` / `transcription.rs`:**
  - Verify what `run_setup` and `LiveSession::begin` do when `supports_language_detection: true` and `selected_language: "auto"`!
  - Note: on `Auto` mode for multilingual TinyASR packs (`en-fa`, `en-es-it-pt`), `RunSetup` populates `candidate_languages` from `settings.spoken_languages` when non-empty (converted via base language match against `info.capabilities.languages`). If empty or no overlap, `None` is passed and `tinylid` considers all `models.langs()`.
  - Because `Plan::Native` returns `LanguageDecision { language: None, source: LanguageSource::Model }`, `run_options.language` is `None` — which signals `TinyAsrSession` to run `tinylid`!
  - Also verify `effective_language` and `ModelManager::set_runtime_capabilities` keep `languages` exact (`canonicalize_supported_languages` only deduplicates and normalizes `zh-Hans`/`zh-Hant` -> `zh`, leaving `en`, `fa`, `es`, `it`, `pt`, `ko` intact).
  - On `Always` mode, `language_detection/policy.rs` line 183 keeps `Plan::Native` whenever `streaming == true`, so TinyASR uses `tinylid` in both live streaming and batch modes automatically!

### 5. Updater Disabling & Packaging

- In `src-tauri/tauri.conf.json`:
  - Set `"createUpdaterArtifacts": false`.
  - Remove `"plugins": { "updater": ... }` (or empty endpoint) AND force `updater_disabled()` in `src-tauri/src/settings.rs` to return `true` so even runtime checks never contact GitHub releases or prompt to overwrite this custom build.
- Keep `"productName": "Handy"` and `"identifier": "com.pais.handy"` so existing settings, shortcuts, permissions, history, and models are preserved.
- Before installing the newly built `.app` to `/Applications/Handy.app`, back up the original `/Applications/Handy.app` to `/Applications/Handy-original-backup.app` (or a backup path outside `/Applications` such as `~/Projects/Handy-tinyasr/Handy-v0.10.3-backup.app` so Spotlight/macOS LaunchServices doesn't show duplicates!).

### 6. Build Prerequisites & Model Pack Installation

1. Install `cmake` via Homebrew (`brew install cmake`).
2. Download `silero-vad-v6.2-F32.gguf` into `src-tauri/resources/models/` (required by Handy).
3. Download the 4 requested TinyASR packs + 3 shared assets from `TelegramMessenger/TinyASR` (or extract from `dkaraush/tinyasr` git repo via sparse checkout — note HF HTTP returned 403 to raw Python `urllib` earlier without proper CLI/UA, so use `hf` / `curl -L` or sparse `git checkout` on `dkaraush/tinyasr`!). Decompress directly into:
   - `~/Library/Application Support/com.pais.handy/models/en-fa.tzf`
   - `~/Library/Application Support/com.pais.handy/models/fa.tzf`
   - `~/Library/Application Support/com.pais.handy/models/en-es-it-pt.tzf`
   - `~/Library/Application Support/com.pais.handy/models/ko.tzf`
   - `~/Library/Application Support/com.pais.handy/models/tinyasr/silero_vad.onnx`
   - `~/Library/Application Support/com.pais.handy/models/tinyasr/tinylid.bin`
   - `~/Library/Application Support/com.pais.handy/models/tinyasr/tinypar.tpar`
   - *(Note: writing to `~/Library/Application Support/com.pais.handy/models/` returned `Operation not permitted` in the sandbox, so that copy step will run outside the sandbox with user permission.)*

## What's Left to the Builder

- Exact `text` metadata key names in `tinyasr/src/model.rs` for probing language codes from `.tzf` headers (read `Model::from_tensors` / `LangInfo` parsing in `tinyasr/src/model.rs`).
- Exact fields/constructors of `transcribe_cpp::{Transcript, StreamUpdate, StreamText, Capabilities}` (verify from crate source in Cargo registry once fetched).
- Exact thread count for `Models::set_threads` / `lid::Model::set_threads` (pick a fast default for Apple Silicon, e.g. `4`, and benchmark against `1` and `6` if helpful).
- Whether `tinylid`'s buffering threshold (0.8 s speech vs 2.5 s wall-audio fallback) feels snappiest; tune within reasonable bounds (e.g. 0.5–1.5 s).
- Unit tests in `tinyasr_backend.rs` and `text.rs` covering: path detection, `.tzf` & `.tzf.gz` header probing, gunzip cache creation/staleness/cleanup, `join_words` (including `join: true`, incremental commits, punctuation), `spoken_languages` candidate intersection/fallback, newline-preserving normalization for TinyASR vs unchanged normalization for GGUF, and `ModelManager` discovery of `.tzf`/`.tzf.gz`.
- End-to-end verification:
  - `cargo test` in `src-tauri/`
  - `bun run build` / frontend TypeScript check (regenerate `bindings.ts` only if any Tauri/Specta type changes — none expected!)
  - `bun run tauri build` producing the macOS `.app` bundle
  - Smoke test with `--transcribe-file` using real/synthesized English (and ideally Persian/Korean/Spanish/Italian if available) audio on each pack
  - Check that `ModelManager` lists all 4 packs with accurate languages, `supports_streaming: true`, and `supports_language_detection: true`, and confirm auto-update checks are disabled.
  - Note: macOS Accessibility/Mic permissions may prompt once after replacing `/Applications/Handy.app` because the local ad-hoc signature (`"signingIdentity": "-"`) changes.

## Key Risks & Mitigations

| Risk | Mitigation |
| --- | --- |
| Replacing `/Applications/Handy.app` with an ad-hoc-signed build resets macOS TCC permissions (Microphone, Accessibility) | Warn the user clearly; keep a backup of the original `Handy.app` at `~/Projects/Handy-tinyasr/Handy-v0.10.3-backup.app`. |
| First release build compiles `transcribe-cpp` (GGML + Metal), `opusic-sys` (libopus), and `tauri` from scratch (~5–15 min) | Expected on first build; check `cargo test --lib` early before the full release bundle. |
| `tinylid` misidentifies very short utterances (<0.5 s) in `Auto` mode | Handy's manual language picker works for all multilingual packs (`en-fa`, `en-es-it-pt`), and single-language packs (`fa`, `ko`) bypass `tinylid` completely. |
| `tinyasr::Model` uses `rust edition = "2024"` while Handy uses `edition = "2021"` | Supported natively by `rustc 1.99.1` (Cargo compiles each crate with its own edition). |
| `~/Library/Application Support/com.pais.handy/models/` is outside sandbox write access | Run only the final model-file copy / app install commands outside the sandbox when needed, keeping compilation and testing sandboxed. |
