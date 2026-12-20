# Set up dictation contexts and live translation

Follow the [Apple Silicon setup instructions](../../BUILD.md#install-the-fork-with-localeditor-on-apple-silicon).
The paths below start in `~/Library/Application Support/com.pais.handy/`.
Edit the installed copies. Keep tokens, personal phrases, and history out of Git.

## Choose vocabulary by app

Edit [hooks/contexts.json](hooks/contexts.json) to map lowercase macOS bundle identifiers to profiles.

- `code` applies the technical dictionary. T3 Code and VS Code use this profile.
- `general` skips technical substitutions. Unlisted apps use this profile.
- `mixed` checks the utterance for technical words such as Git or Docker. It does not read the page.

The hook applies personal rules with scope `all` or the selected profile.
The `blocked` list prevents automatic promotion of ambiguous phrases.
Edits that you make after a paste stay pending until you approve them.
LocalEditor matches corrections to the latest paste for up to three minutes.
It keeps the digest and rule matches in memory. It does not write them to a metrics database.

## Enable English output in T3 Code

1. Select GigaAM Multilingual v2 and the **Live** overlay in Handy.
2. Enable post-processing and select the custom provider that points to LocalEditor.
3. Merge these fields into `LocalEditor/local.json`. Keep the existing token and port.

```json
{
  "post_process_mode": "clear",
  "post_process_app_modes": { "com.t3tools.t3code": "en_prompt" }
}
```

4. Restart LocalEditor with `launchctl kickstart -k "gui/$(id -u)/local.handy.qwen-editor"`.
5. Focus T3 Code and use the dictation shortcut with post-processing. Speak a Russian sentence, then release the shortcut.

The overlay can revise the English preview as you speak. On release, Handy decodes the full GigaAM recording before final post-processing.
The local model skips previews while cold by default. Complete a dictation to load it.
If you select OpenCode for both prompt and post-processing backends, LocalEditor can send partial speech transcripts to OpenCode before you release the shortcut.
Keep both backends set to `local` for on-device processing.

## Limit the context available to the editor

Handy app profiles control the settings for each recording. Enable context-aware post-processing in Handy only if you want to include app context.
Recent dictation history has a separate switch.

For composer vocabulary requests, set `projects_dir` to the parent of your projects and `context_roots` to additional allowed project directories.
Set `kb_projects_dir` to the directory of project notes.
The optional composer handoff uses `ticket_dir` and `origin`. Leave the ticket directory empty to disable it.
See the [local configuration example](local-editor/local.example.json).

## Verify changes

Run `python3 -m unittest discover -s services/handy-ru-mlx/tests` from the repository root.
The installer tests use a temporary home directory.
