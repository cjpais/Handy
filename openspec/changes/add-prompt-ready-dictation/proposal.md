# Proposal

## Why

Handy can remove common fillers, but its built-in editing prompt preserves word order, including abandoned ideas and spoken corrections. People dictating prompts need a way to turn a rough request into clear instructions with their usual shortcut while keeping control over where their words go.

## What Changes

- Add an opt-in **Prompt-ready dictation** setting in Post Process. Show which provider will receive the final transcript. Leave ordinary dictation unchanged for new and existing users until they opt in.
- Rewrite a completed request once, resolving clear self-corrections, removing hesitation and improving readability. Keep the speaker's language, technical terms, constraints and intent. Return the request itself without answering it or adding requirements.
- Use the selected local model or hosted API through Handy's existing provider support. Require fresh opt-in when the destination changes. Never send text to another provider on failure.
- Keep the dedicated Post Process action and its editable prompt independent. Keep file imports and history retries outside automatic rewriting.
- If rewriting fails, keep the pre-rewrite transcript and use Handy's existing warning. Preserve cancellation, history and the user's pre-paste hook.

For example, “Um, create a REST API in Python with Flask, actually use FastAPI, and add JWT authentication” becomes “Create a REST API in Python using FastAPI with JWT authentication.”

## Capabilities

### New Capabilities

- `prompt-ready-dictation` covers automatic rewriting of live dictation, the expected text, provider choice and recovery when rewriting fails.

### Modified Capabilities

## Impact

- Rust settings, Tauri commands and generated bindings expose the opt-in. The React Post Process page and translated copy explain it.
- Dictation routing, provider requests and response handling reuse the existing transcription and paste pipeline. The regular shortcut and `--toggle-transcription` share this behavior.
- Enabling a hosted provider adds a network request, latency and possible provider charges. Audio stays in the transcription pipeline. No new service, model download, database migration or CLI flag is required.
- Additional writing profiles, app-specific context, vocabulary learning and model installation are separate work.
