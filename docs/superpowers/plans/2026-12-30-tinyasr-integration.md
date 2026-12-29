# TinyASR Integration Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Embed Telegram's TinyASR (`dkaraush/tinyasr`) inside a custom local build of Handy v0.10.3 with full Handy feature parity (live streaming overlay, whole-file `tinypar` paragraphs, `tinylid` auto language detection restricted to `spoken_languages`, custom words via `set_context_phrases`, `.tzf`/`.tzf.gz` discovery, cancel/unload isolation, and disabled auto-updater) and install the Persian, English, Korean, Italian, and Spanish packs.

**Architecture:** `tinyasr` is added as a Rust path dependency and dispatched inside `engine_supervisor/worker.rs` alongside `transcribe-cpp` via `ActiveSession`/`ActiveStream`. TinyASR workers always spawn `--cpu-only` (never loading Metal drivers), while `ModelManager` discovers `.tzf`/`.tzf.gz` files and keeps `silero_vad.onnx`, `tinylid.bin`, and `tinypar.tpar` under `models/tinyasr/`. Background file/history jobs bypass the 30 s chunker for `info.arch == "tinyasr"` so `tinypar` formats across the whole file, and newline preservation is gated strictly on TinyASR so GGUF behavior stays unchanged.

**Tech Stack:** Rust (Handy `edition = "2021"`, `tinyasr` `edition = "2024"`, `rustc 1.99.1`), Tauri 2.11.5, Bun 1.5.0, `flate2`, `transcribe-cpp 0.6.0`, `tinyasr` (local path `../../tinyasr`).

**Spec:** `docs/superpowers/specs/2026-12-30-tinyasr-integration-design.md`

## Global Constraints

- Target repo: `/Users/soroushmbabaei/Projects/Handy-tinyasr/Handy`; upstream TinyASR: `/Users/soroushmbabaei/Projects/Handy-tinyasr/tinyasr` (`c2e03f26442ab2e4b9e14c3919a85eede2f86d84`).
- Host: macOS 27.3.1, Apple M5 (`arm64`), 24 GB RAM; keep `identifier: "com.pais.handy"` and `productName: "Handy"`.
- Zero regressions to existing `.gguf` / `.bin` (`transcribe-cpp`) models, shortcuts, paste, history, LLM post-processing, overlay, or VoxLingua107 detector.
- Never load Metal/GPU drivers in a TinyASR worker (`LoadSpec::cpu_only()` returns `true` for `.tzf`/`.tzf.gz`).
- TinyASR accepts **exactly one language** per `Session::new` / `Transcription::new`; never pass `""` or a comma-separated list.
- Keep `silero_vad.onnx`, `tinylid.bin`, and `tinypar.tpar` inside `<models_dir>/tinyasr/` so they never appear in Handy's model picker.
- Disable auto-updater completely (`createUpdaterArtifacts: false`, remove `plugins.updater`, `update_checks_forced_disabled()` returns `true`).
- Back up original `/Applications/Handy.app` to `/Users/soroushmbabaei/Projects/Handy-tinyasr/Handy-v0.10.3-backup.app` before replacing it.
- Requested packs (uncompressed `.tzf`): `en-fa.tzf`, `fa.tzf`, `en-es-it-pt.tzf`, `ko.tzf`, plus `tinyasr/{silero_vad.onnx,tinylid.bin,tinypar.tpar}`.

## Review Focus

1. **Corrupted or truncated `.tzf` / `.tzf.gz` file dropped in `models/`:** `probe_tinyasr_metadata` must return `Err(...)` cleanly (no panic or OOM) so `discover_custom_transcribe_models` skips or marks it without crashing startup or rescan.
2. **Stale `.tzf.gz` cache after replacing the file in place:** `ensure_uncompressed_tzf` must overwrite `<models_dir>/tinyasr/.cache/<stem>.tzf` when the source `.tzf.gz` has a newer mtime or different length, and write atomically via temp file + rename so an interrupted gunzip never leaves a corrupt cache.
3. **Recording stopped before `tinylid` hits its 0.8 s speech threshold in `Auto` streaming mode:** `TinyAsrStream::finalize` must still run `lid.detect` on the buffered audio (falling back to `"en"` if in candidates else `candidates[0]`), create `Session`, push the buffer, finish it, and emit the words instead of returning empty text.
4. **Noisy / silent `Auto` streaming session longer than 4 s:** buffering must cap at 4 s so `tinylid` runs (or falls back) and live transcription starts rather than buffering unbounded audio.
5. **Empty or non-overlapping `spoken_languages` with a multilingual pack (e.g. `spoken_languages: ["ja"]` while using `en-es-it-pt.tzf`):** `select_candidates` must fall back to all `models.langs()` instead of producing an empty candidate list.

---

### Task 1: Build Prerequisites & Model Assets

**Files:**
- Download into repo: `src-tauri/resources/models/silero-vad-v6.2-F32.gguf`
- Stage downloaded TinyASR assets: `/Users/soroushmbabaei/Projects/Handy-tinyasr/assets/` (copied to `~/Library/Application Support/com.pais.handy/models/` in Task 7)

**Interfaces:**
- Produces: `cmake` on `PATH`, `src-tauri/resources/models/silero-vad-v6.2-F32.gguf`, and uncompressed staged files:
  - `assets/en-fa.tzf`, `assets/fa.tzf`, `assets/en-es-it-pt.tzf`, `assets/ko.tzf`
  - `assets/tinyasr/silero_vad.onnx`, `assets/tinyasr/tinylid.bin`, `assets/tinyasr/tinypar.tpar`

- [ ] **Step 1: Install `cmake` via Homebrew and verify version**

Run: `brew install cmake && cmake --version`
Expected: prints `cmake version ...` with exit code 0.

- [ ] **Step 2: Download Handy's required `silero-vad-v6.2-F32.gguf`**

Run:
```bash
mkdir -p /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/resources/models
curl -fL -o /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/resources/models/silero-vad-v6.2-F32.gguf \
  https://huggingface.co/handy-computer/silero-vad-v6.2-gguf/resolve/main/silero-vad-v6.2-F32.gguf
ls -lh /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/resources/models/silero-vad-v6.2-F32.gguf
```
Expected: non-empty `.gguf` file present (~1–2 MB).

- [ ] **Step 3: Fetch the 4 TinyASR packs and 3 support assets from `dkaraush/tinyasr` (via sparse-checkout) and decompress into `assets/`**

Use `git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/tinyasr sparse-checkout add` for:
`models/en-fa.tzf.gz`, `models/fa.tzf.gz`, `models/en-es-it-pt.tzf.gz`, `models/ko.tzf.gz`, `models/silero_vad.onnx.gz`, `models/tinylid.bin.gz`, `models/tinypar.tpar.gz`
(or `hf download TelegramMessenger/TinyASR ...` if sparse fetch is slow), then gunzip with `gzip -dc` into `/Users/soroushmbabaei/Projects/Handy-tinyasr/assets/` (packs at root, support files under `assets/tinyasr/`).

- [ ] **Step 4: Verify file sizes and magic bytes**

Run: Python/shell check verifying `en-fa.tzf`, `fa.tzf`, `en-es-it-pt.tzf`, `ko.tzf` start with `TZF` (1–7), `tinylid.bin` starts with `TLID`, `tinypar.tpar` starts with `TPAR`, and `silero_vad.onnx` is non-empty.
Expected: all 7 files valid and non-empty.

---

### Task 2: Dependency Wiring & `tinyasr_backend` Pure Helpers

**Files:**
- Modify: `src-tauri/Cargo.toml`
- Modify: `src-tauri/src/lib.rs` (add `pub mod tinyasr_backend;`)
- Create: `src-tauri/src/tinyasr_backend.rs`

**Interfaces:**
- Produces:
  - `pub const TINYASR_ARCH: &str = "tinyasr";`
  - `pub const SUPPORT_DIR_NAME: &str = "tinyasr";`
  - `pub const CACHE_DIR_NAME: &str = ".cache";`
  - `pub struct TinyAsrMeta { pub languages: Vec<String> }`
  - `pub fn is_tinyasr_path(path: &Path) -> bool`
  - `pub fn tinyasr_stem(filename: &str) -> Option<&str>` (strips `.tzf.gz` before `.tzf`)
  - `pub fn support_dir_for_model(model_path: &Path) -> PathBuf` (`model_path.parent().join("tinyasr")`)
  - `pub fn has_tinylid(models_dir: &Path) -> bool`
  - `pub fn probe_tinyasr_metadata(path: &Path) -> Result<TinyAsrMeta, String>`
  - `pub fn ensure_uncompressed_tzf(path: &Path, cache_dir: &Path) -> Result<PathBuf, String>`
  - `pub fn remove_cached_tzf(models_dir: &Path, filename: &str)`
  - `pub fn select_candidates(model_langs: &[String], requested: Option<&[String]>) -> Vec<String>`
  - `pub fn join_words(words: &[tinyasr::Word]) -> String`
  - `pub fn append_words(target: &mut String, words: &[tinyasr::Word])`

- [ ] **Step 1: Add `tinyasr` and `flate2` dependencies to `src-tauri/Cargo.toml` and declare `pub mod tinyasr_backend;` in `src-tauri/src/lib.rs`**

Add:
```toml
tinyasr = { path = "../../tinyasr" }
flate2 = "1"
```

- [ ] **Step 2: Write failing unit tests in `src-tauri/src/tinyasr_backend.rs`**

Include tests for:
- `path_detection_matches_tzf_and_tzf_gz_only`: accepts `en-fa.tzf`, `en-fa.tzf.gz`; rejects `model.gguf`, `model.bin`, `model.tzf.partial`, `model.TZF`, `silero_vad.onnx`.
- `tinyasr_stem_strips_longest_suffix`: `"en-fa.tzf.gz" -> Some("en-fa")`, `"fa.tzf" -> Some("fa")`, `"a.bin" -> None`.
- `probe_tzf3_and_gz_extracts_languages_without_reading_tensors`: construct minimal synthetic TZF7 bytes (`b"TZF7"`, cfg `n_langs = 2`, text `lang.0 = "en"`, `lang.1 = "fa"`, truncated after text map) written to `.tzf` and gzipped `.tzf.gz`; assert `probe_tinyasr_metadata` returns `["en", "fa"]` for both.
- `probe_tzf2_uses_legacy_lang_table`: synthetic TZF2 bytes with `n_langs = 2`, `lang.0 = 0`, `lang.1 = 7`; assert `["en", "fa"]`.
- `probe_rejects_bad_magic_and_truncated_headers`: garbage bytes and 3-byte file return `Err(...)` without panic.
- `ensure_uncompressed_tzf_caches_refreshes_and_cleans_up`: decompresses `.tzf.gz` to `cache_dir/<stem>.tzf`, skips re-decompress when unchanged, re-decompresses when source content/size or mtime changes, and `remove_cached_tzf` deletes the cached file without touching other files.
- `select_candidates_intersects_spoken_languages_and_falls_back`:
  - `(["en", "es", "it", "pt"], Some(["en", "es", "it"])) -> ["en", "es", "it"]`
  - `(["en", "es", "it", "pt"], Some(["EN-US", "it_IT"])) -> ["en", "it"]` (base-subtag match returns model's own code)
  - `(["en", "es", "it", "pt"], Some(["ja"])) -> ["en", "es", "it", "pt"]` (no overlap fallback)
  - `(["en", "es", "it", "pt"], None) -> ["en", "es", "it", "pt"]`
  - `(["en", "es", "it", "pt"], Some([])) -> ["en", "es", "it", "pt"]`
- `join_and_append_words_respect_join_flag`: handles normal spaces, `join: true` characters (no preceding space), RTL Persian words, and incremental `append_words` across commit boundaries (no leading space on empty target, space iff `!first.join` on non-empty target).

- [ ] **Step 3: Run tests to verify failure**

Run: `cargo test --manifest-path /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/Cargo.toml --lib tinyasr_backend`
Expected: FAIL (functions unimplemented / missing bodies).

- [ ] **Step 4: Implement pure helpers in `src-tauri/src/tinyasr_backend.rs`**

Key notes:
- `probe_tinyasr_metadata` wraps `File` in `BufReader` (or `GzDecoder` for `.tzf.gz`), reads magic (`TZF1`..`TZF7`), `cfg` map (`u32` count of `(u16 len, utf8 key, i32 val)`), and for `TZF3`..`TZF7` the `text` map (`u32` count of `(u16 len, utf8 key, u16 len, utf8 val)`), capping counts/string lengths against malformed headers so bad files cannot OOM. Matches `tinyasr/src/model.rs` `legacy_langs` (`V2 = ["en", "ru", "uk", "es", "it", "pt", "uz", "fa", "km"]`) and `file_langs` (`lang.K`).
- `ensure_uncompressed_tzf` stores a tiny metadata sidecar (`<stem>.tzf.meta` with source size + mtime) or compares mtime/size against a temp file + `fs::rename` so stale `.tzf.gz` replacements always refresh atomically.
- `remove_cached_tzf` removes `<models_dir>/tinyasr/.cache/<stem>.tzf` and its sidecar if present.

- [ ] **Step 5: Run tests to verify pass**

Run: `cargo test --manifest-path /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/Cargo.toml --lib tinyasr_backend`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy add src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/src/lib.rs src-tauri/src/tinyasr_backend.rs
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy commit -m "feat: add TinyASR dependency and model/metadata helpers"
```

---

### Task 3: `TinyAsrSession` and `TinyAsrStream` Runtime

**Files:**
- Modify: `src-tauri/src/tinyasr_backend.rs`

**Interfaces:**
- Consumes: Task 2 helpers, `crate::engine_supervisor::LoadedInfo`, `transcribe_cpp::{Capabilities, RunOptions, StreamText, StreamUpdate, Transcript}`.
- Produces:
  - `pub struct TinyAsrSession`
    - `pub fn load(model_path: &Path) -> Result<(Self, LoadedInfo), String>`
    - `pub fn run(&mut self, pcm: &[f32], options: &RunOptions, candidate_languages: Option<&[String]>) -> Result<Transcript, String>`
    - `pub fn stream(&mut self, options: &RunOptions, candidate_languages: Option<&[String]>) -> Result<TinyAsrStream<'_>, String>`
  - `pub struct TinyAsrStream<'a>`
    - `pub fn feed(&mut self, pcm: &[f32]) -> Result<StreamUpdate, String>`
    - `pub fn text(&self) -> StreamText`
    - `pub fn language(&self) -> Option<String>`
    - `pub fn finalize(&mut self, want_language: bool) -> Result<(StreamUpdate, StreamText, Option<String>), String>`
    - `pub fn reset(&mut self)`

- [ ] **Step 1: Inspect `transcribe_cpp::{Capabilities, Transcript, StreamText, StreamUpdate}` exact field definitions from Cargo registry**

Check exact structs/fields in `~/.cargo/registry/src/*/transcribe-cpp-0.6.0/src/` so every field initializer compiles cleanly without guessing.

- [ ] **Step 2: Write failing unit tests for stream state machine and language selection in `src-tauri/src/tinyasr_backend.rs`**

Include tests for:
- `resolve_language_prefers_explicit_then_single_then_auto`: explicit valid code returns immediately; single-language ignores `None` and returns `languages[0]`; multilingual `None` delegates to `candidates` (default `"en"` if present else `candidates[0]`).
- `apply_events_handles_commit_partial_and_replace`: `Commit` appends with proper spacing, `Partial { open, tail }` replaces `tentative` without altering `committed`, `Replace` overwrites entire `committed` (as `tinypar` emits on `finish`).
- `pending_buffer_decision_thresholds`: speech >= 12,800 samples (0.8 s) triggers detection; buffered >= 40,000 samples (2.5 s) with any speech triggers detection; buffered >= 64,000 samples (4.0 s) triggers fallback even without speech; `finalize` before threshold triggers detection on whatever was buffered.

- [ ] **Step 3: Run tests to verify failure**

Run: `cargo test --manifest-path /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/Cargo.toml --lib tinyasr_backend`
Expected: FAIL (new helpers/types not yet defined).

- [ ] **Step 4: Implement `TinyAsrSession` and `TinyAsrStream` in `src-tauri/src/tinyasr_backend.rs`**

Key details:
- `TinyAsrSession::load(model_path)`:
  - Resolve `support = support_dir_for_model(model_path)`, verify `silero_vad.onnx` exists (return clear error naming the missing path if not).
  - Call `ensure_uncompressed_tzf(model_path, &support.join(CACHE_DIR_NAME))`.
  - Load `tinyasr::Models::load_file(&tzf_path, &vad_path)`.
  - Configure `set_threads` to `std::thread::available_parallelism().map(|n| n.get().clamp(1, 4)).unwrap_or(4)`.
  - If `support.join("tinypar.tpar").is_file()`, call `models.set_para_file(Some(&para_path))` (warn on failure, do not fail load).
  - If `support.join("tinylid.bin").is_file()`, load `tinyasr::lid::Model::from_file(&lid_path)`, call `set_vad(&vad_bytes)` and `set_threads(threads)` (warn on failure).
  - Build `LoadedInfo` with `arch: "tinyasr"`, `variant: "int4"`, `backend: "cpu"`, `device: "CPU"`, `device_uuid: None`, `on_gpu: false`, `supports_streaming: true`, `supports_translate: false`, `supports_language_detect: languages.len() == 1 || lid.is_some()`, `languages`, `supports_initial_prompt: false`, `supports_long_form: true`, `supports_vocabulary: true`.
- `TinyAsrStream`:
  - Two states: `Active(tinyasr::Session<'a>)` and `PendingLid { buffer: Vec<f32>, candidates: Vec<String>, vocabulary: Vec<String> }`.
  - When transitioning `PendingLid -> Active`, run `lid.detect(&buffer, &candidate_refs)`, create `Session::new`, call `set_context_phrases` if vocabulary non-empty, replay `session.push(&buffer)`, and emit resulting `StreamUpdate`.
  - On `finalize`, if still `PendingLid`, force detection on `buffer` (falling back to `"en"` if in candidates else `candidates[0]`), create `Session`, push `buffer`, then call `session.finish()`. Clear `tentative` after `finish()`.
  - Track `revision`, `input_received_ms`, `audio_committed_ms`, `buffered_ms` cleanly in `StreamUpdate`.

- [ ] **Step 5: Run tests to verify pass**

Run: `cargo test --manifest-path /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/Cargo.toml --lib tinyasr_backend`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy add src-tauri/src/tinyasr_backend.rs
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy commit -m "feat: implement TinyAsrSession batch and streaming engine"
```

---

### Task 4: IPC Protocol, Supervisor & Worker Dispatch

**Files:**
- Modify: `src-tauri/src/engine_supervisor/protocol.rs`
- Modify: `src-tauri/src/engine_supervisor/supervisor.rs`
- Modify: `src-tauri/src/engine_supervisor/worker.rs`
- Modify: callers of `transcribe_since` / `start_stream` in `src-tauri/src/managers/transcription.rs` and `src-tauri/src/managers/transcription/live.rs` (pass `None` until Task 5 wires `candidate_languages`)

**Interfaces:**
- Modifies:
  - `Request::Run { options: RunOptions, #[serde(default)] candidate_languages: Option<Vec<String>> }`
  - `Request::StreamBegin { run: RunOptions, stream: StreamOptions, #[serde(default)] candidate_languages: Option<Vec<String>> }`
  - `LoadSpec::cpu_only(&self) -> bool` (returns `true` for `Backend::Cpu || crate::tinyasr_backend::is_tinyasr_path(&self.path)`)
  - `EngineSupervisor::transcribe_since(&self, mark: CancelMark, pcm: Vec<f32>, run: RunOptions, candidate_languages: Option<Vec<String>>) -> Result<Transcript, EngineError>`
  - `EngineSupervisor::start_stream(&self, run: RunOptions, stream: StreamOptions, candidate_languages: Option<Vec<String>>, on_progress: impl FnMut(StreamProgress) + Send + 'static) -> Result<StreamHandle, EngineError>`

- [ ] **Step 1: Update `protocol.rs` and add round-trip test for `candidate_languages`**

Add `candidate_languages: Option<Vec<String>>` with `#[serde(default)]` to `Request::Run` and `Request::StreamBegin`. Add unit test verifying `Some(vec!["en".into(), "es".into()])` round-trips and missing JSON field defaults to `None`.

- [ ] **Step 2: Update `supervisor.rs` with `LoadSpec::cpu_only` check and `candidate_languages` forwarding**

Add test `tinyasr_load_spec_forces_cpu_only` verifying `LoadSpec { path: PathBuf::from("en-fa.tzf"), backend: Backend::Auto, device: DeviceSelector::Auto }.cpu_only() == true` and `.tzf.gz` too, while `.gguf` stays `false`.

- [ ] **Step 3: Update `worker.rs` to dispatch via `ActiveSession` and `ActiveStream`**

Replace `Option<(Session, LoadedInfo)>` with `Option<(ActiveSession, LoadedInfo)>`:
- `enum ActiveSession { TranscribeCpp(Session), TinyAsr(TinyAsrSession) }`
- `enum ActiveStream<'a> { TranscribeCpp(Stream<'a>), TinyAsr(TinyAsrStream<'a>) }`
- On `Request::Load`, drop the previous `ActiveSession` first, then dispatch on `is_tinyasr_path(&path)`.
- On `Request::Run` and `Request::StreamBegin`, dispatch uniformly, passing `candidate_languages.as_deref()` to `TinyAsrSession`.
- Update `managers/transcription.rs` and `live.rs` call sites (passing `None` until Task 5 wires real candidates).

- [ ] **Step 4: Run `engine_supervisor` tests**

Run: `cargo test --manifest-path /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/Cargo.toml --lib engine_supervisor`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy add src-tauri/src/engine_supervisor/ src-tauri/src/managers/transcription.rs src-tauri/src/managers/transcription/live.rs
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy commit -m "feat: dispatch TinyASR models inside engine_supervisor worker"
```

---

### Task 5: Newline-Preserving Normalization (TinyASR Only) & Whole-File Background Jobs

**Files:**
- Modify: `src-tauri/src/audio_toolkit/text.rs`
- Modify: `src-tauri/src/audio_toolkit/mod.rs` (re-export helper)
- Modify: `src-tauri/src/managers/transcription.rs`
- Modify: `src-tauri/src/managers/transcription/live.rs`
- Modify: `src-tauri/src/managers/transcription/job.rs`

**Interfaces:**
- Produces:
  - `pub fn normalize_transcription_output_preserving_newlines(text: &str) -> String` in `audio_toolkit/text.rs`
  - `RunSetup::preserve_newlines: bool` (`info.arch == TINYASR_ARCH`)
  - `RunSetup::candidate_languages: Option<Vec<String>>` (from `settings.spoken_languages` when `info.arch == TINYASR_ARCH` and `run_options.language.is_none()`, else `None`)
- Modifies:
  - `post_process_transcription_text(..., preserve_newlines: bool)`
  - `run_batch(..., candidate_languages: Option<&[String]>)`
  - `transcribe_in_chunks`: when `info.arch == TINYASR_ARCH`, run single whole-file `run_batch` (with `control.proceed()`, `control.progress(0, total)` / `control.progress(total, total)`, and retry on `EngineError::Cancelled` up to `MAX_CHUNK_ATTEMPTS`).

- [ ] **Step 1: Write failing tests in `audio_toolkit/text.rs` and `managers/transcription.rs`**

In `text.rs`:
- `normalize_preserving_newlines_keeps_paragraphs_and_collapses_stutters_per_line`:
  - `"first  line   one\n\n\nsecond wh wh wh line\nthird  line"` -> `"first line one\n\nsecond wh line\nthird line"`
- `normalize_default_still_flattens_newlines`:
  - `"first\n\nsecond"` -> `"first second"` (confirms GGUF path unchanged)

In `transcription.rs`:
- `tinyasr_run_setup_sets_preserve_newlines_and_candidates`:
  - `LoadedInfo` with `arch: "tinyasr"`, `languages: ["en", "es", "it", "pt"]`, `settings.spoken_languages: ["en", "es", "it"]`, `LanguageDecision { language: None, source: LanguageSource::Model }` -> `preserve_newlines == true` and `candidate_languages == Some(vec!["en", "es", "it"])`.
  - Same with `arch: "whisper"` -> `preserve_newlines == false` and `candidate_languages == None`.
- `post_process_preserves_tinypar_breaks_only_when_flagged`: checks `preserve_newlines = true` keeps `\n\n` while `false` collapses it to `" "`.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/Cargo.toml --lib "normalize_preserving_newlines|tinyasr_run_setup|post_process_preserves_tinypar"`
Expected: FAIL.

- [ ] **Step 3: Implement newline-preserving normalizer, thread `preserve_newlines` + `candidate_languages`, and add whole-file TinyASR branch in `job.rs`**

- In `text.rs`: normalize line endings (`\r\n`/`\r` -> `\n`), split on `\n`, run `collapse_stutters` + `MULTI_SPACE_PATTERN` + `.trim()` per line, collapse runs of 2+ blank lines to a single empty line (`\n\n`), trim leading/trailing blank lines.
- In `transcription.rs` / `live.rs`: pass `setup.candidate_languages.as_deref()` into `start_stream` and `run_batch`, and pass `setup.preserve_newlines` into `post_process_transcription_text`.
- In `job.rs`: extract the small retry loop shared between the chunked path and the whole-file TinyASR branch (`if info.arch == TINYASR_ARCH`). Keep `transcribe-cpp` chunking untouched.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/Cargo.toml --lib "audio_toolkit::text|managers::transcription"`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy add src-tauri/src/audio_toolkit/ src-tauri/src/managers/transcription.rs src-tauri/src/managers/transcription/
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy commit -m "feat: preserve TinyASR paragraph breaks, spoken_languages candidates, and whole-file jobs"
```

---

### Task 6: `ModelManager` Discovery & Cache Cleanup

**Files:**
- Modify: `src-tauri/src/managers/model.rs`

**Interfaces:**
- Consumes: `tinyasr_backend::{tinyasr_stem, probe_tinyasr_metadata, has_tinylid, remove_cached_tzf}`
- Modifies: `discover_custom_transcribe_models` and `delete_model` in `src-tauri/src/managers/model.rs`

- [ ] **Step 1: Write failing tests in `src-tauri/src/managers/model.rs`**

Add tests using `TempDir`:
- `discovers_tzf_and_tzf_gz_models_and_ignores_support_subdir`:
  - Place valid synthetic `en-fa.tzf`, `ko.tzf.gz`, `tinyasr/silero_vad.onnx`, `tinyasr/tinylid.bin`, and `corrupt.tzf` in temp `models_dir`.
  - Assert `en-fa` has `supported_languages == ["en", "fa"]`, `supports_streaming == true`, `supports_translation == false`, `supports_language_selection == true`, `supports_language_detection == true`, `is_custom == true`, `description == "TinyASR (INT4 Zipformer)"`.
  - Assert `ko` has `supported_languages == ["ko"]`, `supports_language_selection == false`, `supports_language_detection == true`.
  - Assert `tinyasr/*` files are not listed and `corrupt.tzf` is skipped cleanly without error.
- `multilingual_tzf_without_tinylid_disables_language_detection`: same without `tinyasr/tinylid.bin` -> `en-fa` has `supports_language_detection == false`, single-language `ko` stays `true`.
- `deleting_tzf_gz_removes_cached_tzf`: verifies `remove_cached_tzf` cleans `models/tinyasr/.cache/en-fa.tzf` on deletion.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test --manifest-path /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/Cargo.toml --lib "discovers_tzf|multilingual_tzf_without_tinylid|deleting_tzf_gz"`
Expected: FAIL.

- [ ] **Step 3: Implement `.tzf` / `.tzf.gz` discovery and cache cleanup in `src-tauri/src/managers/model.rs`**

Check `.tzf.gz` before `.tzf` before `.bin` / `.gguf`. Probe via `tinyasr_backend::probe_tinyasr_metadata(&path)` (skip with `warn!` on error), check `has_tinylid(models_dir)`, populate `ModelInfo`, and call `remove_cached_tzf(&self.models_dir, &model_info.filename)` inside `delete_model` for `.tzf.gz` models.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test --manifest-path /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy/src-tauri/Cargo.toml --lib managers::model`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy add src-tauri/src/managers/model.rs
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy commit -m "feat: discover and clean up TinyASR .tzf/.tzf.gz models"
```

---

### Task 7: Disable Auto-Updater, Build, Install & End-to-End Verify

**Files:**
- Modify: `src-tauri/tauri.conf.json`
- Modify: `src-tauri/src/settings.rs`

**Interfaces:**
- Disables updater at both bundle config and runtime (`update_checks_forced_disabled()` returns `true`).

- [ ] **Step 1: Disable updater in `src-tauri/tauri.conf.json` and `src-tauri/src/settings.rs`**

- `tauri.conf.json`: set `"createUpdaterArtifacts": false`, remove `"plugins"` updater block.
- `settings.rs`: make `update_checks_forced_disabled()` return `true` (keeping its signature and `update_checks_effectively_enabled` contract intact). Check/update any existing unit test referencing `update_checks_forced_disabled`.

- [ ] **Step 2: Commit updater disable change**

```bash
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy add src-tauri/tauri.conf.json src-tauri/src/settings.rs
git -C /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy commit -m "chore: disable auto-updater for custom TinyASR build"
```

- [ ] **Step 3: Verify formatting, full Rust unit tests, and frontend build**

Run:
```bash
cd /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy
bun install
bun run build
cargo fmt --manifest-path src-tauri/Cargo.toml -- --check
cargo test --manifest-path src-tauri/Cargo.toml --lib
```
Expected: all pass cleanly.

- [ ] **Step 4: Build production macOS app bundle**

Run: `cd /Users/soroushmbabaei/Projects/Handy-tinyasr/Handy && bun run tauri build --bundles app`
Expected: creates `src-tauri/target/release/bundle/macos/Handy.app`.

- [ ] **Step 5: Install staged model assets and replace `/Applications/Handy.app` (with backup)**

Run outside sandbox (user approval required for `~/Library/Application Support/com.pais.handy/` and `/Applications/Handy.app`):
1. Quit running Handy if active.
2. Back up `/Applications/Handy.app` to `/Users/soroushmbabaei/Projects/Handy-tinyasr/Handy-v0.10.3-backup.app` (do not overwrite an existing backup).
3. Copy `assets/*.tzf` to `~/Library/Application Support/com.pais.handy/models/` and `assets/tinyasr/*` to `~/Library/Application Support/com.pais.handy/models/tinyasr/`.
4. Copy `src-tauri/target/release/bundle/macos/Handy.app` to `/Applications/Handy.app`.

- [ ] **Step 6: End-to-end smoke test**

- Generate short 16 kHz WAV test clips via macOS `say` (e.g. English, Spanish, Italian, Korean if installed; plus a check loading `fa.tzf` and `en-fa.tzf`).
- Run `/Applications/Handy.app/Contents/MacOS/handy --transcribe-file <wav> --model en-fa` (and `en-es-it-pt`, `ko`, `fa`) and verify accurate transcripts, `Auto` mode detection, `supports_streaming`, and CPU-only backend (no Metal init in logs).
- Note to user: macOS Microphone/Accessibility permissions may prompt once due to ad-hoc re-signing (`"signingIdentity": "-"`).
