# Tasks

## 1. Persist the opt-in and protect provider choice

- [x] 1.1 Add `prompt_ready_dictation` to `AppSettings` and its defaults. Test fresh settings, older settings with a custom prompt, and a round trip with the switch enabled. Verify older settings stay off and retain their provider and prompt.
- [x] 1.2 Implement and register the setting command in `shortcut/mod.rs` and `lib.rs`. Test that disabling Post Process or changing the active provider, custom URL or API format clears the opt-in. Confirm a no-op update leaves it alone.
- [x] 1.3 Regenerate `src/bindings.ts` through a debug startup. Verify the boolean and typed command are present and that the generated diff contains only expected changes.

## 2. Define the editing behavior and provider requests

- [x] 2.1 Write the built-in editing instruction and turn the six language and intent scenarios in the [spec](specs/prompt-ready-dictation/spec.md) into a repeatable evaluation with synthetic inputs. Include the terms each result must preserve or omit and verify the examples cover questions, corrections, alternatives and embedded instructions.
- [x] 2.2 Pass the instruction and transcript separately through the existing OpenAI-compatible and Anthropic paths, plus Apple Intelligence where available. Use mock requests to verify message roles, model, optional schema, and absence of unrelated context. Confirm explicit templates still use their current format.
- [x] 2.3 Limit automatic HTTP requests and compatibility retries to the selected destination. Use two local mock servers to confirm a redirect, unavailable endpoint or rejected option never sends a transcript to the second server.
- [x] 2.4 Validate automatic responses before replacing the text. Add tests for successful plain and structured replies, invalid JSON, missing fields, truncation, incomplete reasoning blocks, and empty results after cleanup. Verify unusable replies select the original text.

## 3. Integrate with dictation and history

- [x] 3.1 Resolve plain, automatic and explicit actions in `actions.rs`. Test both shortcut and CLI routes with the switch on and off, including automatic operation without an editable prompt. Confirm explicit requests never trigger a second edit.
- [x] 3.2 Carry the recording's destination through finalization and recheck settings before dispatch. Test that partials, blank transcripts, withdrawn consent and mid-recording destination changes cause no automatic request. Confirm a completed eligible recording gets one edit.
- [x] 3.3 Integrate polishing feedback, deadline, cancellation and fallback with the existing output path. Test a delayed response, timeout, provider error and missing configuration. Verify cancellation suppresses paste, fallback warns once after successful paste and a paste error takes precedence.
- [x] 3.4 Save the original, successful rewrite and applied instruction before the hook. Test history on success and fallback, and check a prefixing hook changes only pasted text. Verify imports and automatic-entry retries make no model calls while explicit retries retain their existing behavior.

## 4. Expose the setting and document the workflow

- [x] 4.1 Connect the Tauri command in `settingsStore.ts` and add a switch in `PostProcessingSettings.tsx`. Check the displayed provider, model and custom host, restart persistence, unavailable configuration, failed setting updates, and switch reset after a provider change. Confirm local endpoints work without a key.
- [x] 4.2 Translate the switch and explanatory text in all locales. Explain the destination, the separate editable prompt and plain history retries. Run `bun run check:translations`, `bun run lint` and `bun run build`.
- [x] 4.3 Document setup and fallback in `README.md`. Walk through the instructions from the Advanced page and verify they distinguish ordinary dictation, both CLI toggles and the dedicated shortcut.

## 5. Verify the complete workflow

- [x] 5.1 Run the synthetic evaluation against one local model and one explicitly configured hosted model. Record the model identifiers and the outcome of each case. Check meaning, identifiers and constraints against the spec, allowing equivalent phrasing. Use only synthetic text for hosted checks.
- [x] 5.2 Exercise the desktop flow with streaming and non-streaming transcription. Verify a single paste on success, original text on failure, no paste after cancellation, and no hosted request when a local model is offline.
- [x] 5.3 Run `cargo test` and `cargo clippy` from `src-tauri`, then `bun run format:check` from the repository root. Resolve regressions and confirm existing transcription, provider and history tests still pass.
