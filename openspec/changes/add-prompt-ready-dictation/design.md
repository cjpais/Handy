# Design

## Context

See [the proposal](proposal.md) for motivation and [the scenarios](specs/prompt-ready-dictation/spec.md) for expected results.

Handy already normalizes transcripts and removes language-specific fillers in `managers/transcription.rs` and `audio_toolkit/text.rs`. In `actions.rs`, the ordinary and dedicated actions pass a boolean into the output pipeline. Only the dedicated action requests a user-selected prompt. The Post Process settings page is available after enabling Post Processing under Advanced and Experimental Features.

Two details shape the design. First, the existing editable “Improve Transcriptions” template tells the model to preserve word order. Second, `managers/transcription_jobs.rs` uses the saved `post_process_requested` flag to decide whether to run the currently selected prompt on retry.

## Goals / Non-Goals

**Goals**

- Keep one decision point for live dictation and one path for history, hooks, paste, cancellation and warnings.
- Make the editing instructions independent of the model protocol and the user's editable templates.
- Keep provider selection explicit across configuration changes and failures.

**Non-goals**

- Change speech recognition, live previews, filler dictionaries, or user-defined prompts.
- Add a model runtime, a provider registry, a new shortcut, or an extra model call to evaluate the first response.

## Decisions

### 1. Put the opt-in beside provider settings

Add a persisted `prompt_ready_dictation` boolean in `AppSettings`, defaulting to false for both new and older settings. Expose a Tauri setting command through `shortcut/mod.rs` and `lib.rs`, regenerate `src/bindings.ts` in debug, and connect the command to `settingsStore.ts`. Using the existing `post_process_enabled` flag alone would silently opt existing users into sending every ordinary dictation for editing.

In `PostProcessingSettings.tsx`, show a translated switch alongside the provider configuration. Explain that it uses built-in editing instructions for ordinary dictation and that the editable prompt belongs to the dedicated action. Show the provider and model, or the native provider's display name for Apple Intelligence. For Custom, show the parsed host and port without credentials or query values. Explain when text goes to an external provider. Keep the switch off until the provider and model are configured. Local servers can work without a key.

Clear the opt-in in the same backend write that disables Post Process, changes the active provider or changes its endpoint. Treat a custom API format change as an endpoint change. Refresh the store after these writes so the switch reflects the backend. Model changes within the same destination keep using the selected model. Do not copy URLs or keys into a second settings record.

### 2. Choose one operation for each dictation

Resolve the action in Rust. Keep the dedicated action's existing behavior, including the CLI path. For automatic dictation, capture the eligible provider identity, endpoint, API format and model with the recording session. Check them against the active settings before dispatch. If the selection changed or consent was withdrawn, use ordinary output for that recording. Never resolve a pending rewrite against a new destination. Pass one consistent settings snapshot into execution.

```text
Final transcript after existing cleanup
    |
    +-- dedicated action   --> selected editable prompt ------+
    +-- ordinary, opted in --> built-in editing instructions -+
    +-- ordinary, off      --> original transcript -----------+
                                                              |
    +---------------------------------------------------------+
    v
History if saved --> existing hook --> paste
```

Represent these choices as distinct operations in the output path. Combining two booleans independently at each call site could run both edits or show the polishing overlay for a plain transcription. Bypass automatic rewriting on blank text, partial transcripts and background jobs. Reuse the current polishing feedback and cancellation checks around the chosen operation.

### 3. Use one built-in editing instruction across providers

Keep one editing instruction in Rust, separate from the editable prompt list. A new editable default would require merging user settings and could change the prompt used for unrelated work. The instruction treats the transcript as quoted material, allows reordering for clarity, resolves only clear corrections, preserves alternatives and exact constraints, and returns only the edited request. Include an example of a question that stays a question. Give the model no tools, previous turns or application context.

Reuse the provider paths in `actions.rs` and `llm_client.rs`. For OpenAI-compatible requests, send instructions as the system message and the final transcript as the user message, with the existing transcription schema where supported. For Anthropic Messages, use the top-level system instruction and a separate user message for automatic requests. Preserve single-prompt requests for editable templates. Use the existing native system and user arguments for Apple Intelligence where available.

Use an HTTP client policy for automatic requests that rejects redirects and retains the direct loopback connection behavior. Keep the policy separate from the shared clients used for model discovery and explicit requests. Existing compatibility retries for rejected optional parameters can reuse the same provider and model within the same deadline. Never send a successful edit through a second pass. Never retry a malformed success as a new request.

### 4. Validate the response before replacing the transcript

Retain the original normalized transcript throughout the operation. For automatic structured responses, require a valid object with a string `transcription` field. The current editable flow can return raw content on a parse failure, which would expose a response envelope in a prompt. Keep strict handling scoped to automatic rewrites.

Reject truncated responses, missing content, incomplete reasoning blocks, and empty text after existing response cleanup. Use the existing 60-second overall budget and cancellation guard. Keep synchronous native inference off the asynchronous wait path so the deadline and cancellation can discard late results. On failure, return the original transcript and set the existing failure indicator. On cancellation, stop before paste. Reuse `NoticeCode::PostProcessFailed` after a successful fallback paste and preserve paste-error precedence.

### 5. Separate the saved result from the retry decision

For a successful automatic rewrite, save the original transcript, the edited text and the built-in instruction in the existing history fields. For failure, save only the original text. Leave `post_process_requested` false for ordinary dictations, including failed transcriptions. That flag instructs a future retry to run the user's selected template. Setting it for automatic rewrites would run a different prompt and potentially send an old transcript to another provider. Keep it true for explicit Post Process entries.

History is saved before the transcription hook. Pass only the chosen output through that hook, then use the existing paste path. This preserves current hook and tray behavior without a database migration.

## Risks / Trade-offs

- **Model quality varies.** A well-formed response can still answer a question or lose a negation. Use the spec examples as a human-reviewed quality check on a local model and a hosted model. Compare meaning and exact constraints, allowing equivalent phrasing. Protocol tests alone cannot establish editing quality.
- **Slow models delay paste.** Preserve the polishing indicator, cancellation and bounded fallback. A cancelled remote request may already have reached the chosen provider.
- **A custom host can forward requests.** Handy controls its direct destination. Show the configured host and avoid promising that a local server's own processing stays offline.
- **Retrying automatic dictation produces a plain transcript.** Document this behavior alongside the switch. Reusing the editable prompt on retry would change the meaning of the saved request.

## Migration Plan

Load missing settings as off and preserve existing provider, prompt and shortcut choices. Roll out the switch within the current experimental Post Process page. No history backfill is needed. Users can turn off the switch immediately. Reverting the feature leaves existing history readable and the extra setting unused by older builds.
