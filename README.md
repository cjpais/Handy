# Handy (macOS Native Fork)

[![Discord](https://img.shields.io/badge/Discord-%235865F2.svg?style=for-the-badge&logo=discord&logoColor=white)](https://discord.com/invite/WVBeWsNXK4)

This fork (`dadg-tech/Handy`) is a **ground-up native macOS 15+ rewrite** of [cjpais/Handy](https://github.com/cjpais/Handy). The previous Tauri, WKWebView, React/TypeScript frontend, and Windows/Linux packaging have been completely removed and replaced with a two-process **SwiftUI + Rust** stack:

- **Native SwiftUI & AppKit host (`macos-ui/` → `HandyUI`)** — Owns the main workspace/settings window, menu bar popover, Rose Glass UI, EN/RU localization, permissions onboarding, and floating Notch/Pill recording HUD.
- **Pure Rust engine (`backend/` → `handy-engine`)** — Launched alongside `HandyUI` inside `Handy.app/Contents/MacOS/`; handles microphone capture (`handy-recorder`), Silero/Earshot VAD, isolated speech-to-text (`transcribe-cpp` with Metal on Apple Silicon / CPU on Intel, plus optional HTTP STT), SQLite history with pagination and search, global shortcuts (`handy-keys`), and clipboard/Accessibility paste.
- **Authenticated Local IPC & MCP** — The SwiftUI host talks to `handy-engine` exclusively over private, PID-bound loopback IPC (`ui_ipc.json`, REST + SSE). An optional public Control API and Streamable HTTP / `handy-engine mcp-stdio` MCP server (`control_api.json`) expose automation hooks to external tools.
- **Voice Studio & In-Process Editor** — Includes a native Voice Studio (live Mermaid canvas, Hermes/T3 integrations, Piper TTS, acoustic echo cancellation) and an in-process Rust `EditorRuntime` with macOS Keychain secret storage and context-aware post-processing.

> **Compatibility:** macOS 15 (Sequoia) or later. Windows and Linux builds are no longer supported in this fork.

## Quick Start

Follow [BUILD.md](BUILD.md) to build or install the signed app (or download a prebuilt macOS archive from [Releases](https://github.com/dadg-tech/Handy/releases)). Launch Handy, grant Microphone and Accessibility permissions, choose a model and set a dictation shortcut. Settings, recordings and models live under `~/Library/Application Support/com.pais.handy/`.

## Sponsors

<div align="center">
  We're grateful for the support of our sponsors who help make Handy possible:
  <br><br>
  <a href="https://wordcab.com">
    <img src="sponsor-images/wordcab.png" alt="Wordcab" width="120" height="120">
  </a>
  &nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;
  <a href="https://github.com/epicenter-so/epicenter">
    <img src="sponsor-images/epicenter.png" alt="Epicenter" width="120" height="120">
  </a>
  &nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;
  <a href="https://boltai.com?utm_source=handy">
    <img src="sponsor-images/boltai.jpg" alt="Bolt AI" width="120" height="120">
  </a>
  &nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;
  <a href="https://cantydigital.com.au/">
    <img src="sponsor-images/cantydigital.png" alt="Canty Digital" width="120" height="120">
  </a>
</div>

## Integrations

<a href="https://www.raycast.com/mattiacolombomc/handy" title="Install Handy Raycast Extension"><img src="https://www.raycast.com/mattiacolombomc/handy/install_button@2x.png?v=1.1" height="64" style="height: 64px;" alt="Install handy Raycast Extension" /></a>

Control Handy from [Raycast](https://www.raycast.com) — start/stop recording, browse transcript history, manage dictionary, switch models and languages.

[Source](https://github.com/mattiacolombomc/raycast-handy) · by [@mattiacolombomc](https://github.com/mattiacolombomc)

### CLI Parameters

Handy supports command-line flags for controlling a running instance and customizing startup behavior. Run these examples after setting `alias handy=/Applications/Handy.app/Contents/MacOS/HandyUI`.

**Remote control flags** (sent to an already-running instance via local IPC; if Handy isn't running, the toggle flags start it and begin recording):

```bash
handy --toggle-transcription    # Toggle recording on/off
handy --toggle-post-process     # Toggle recording with post-processing on/off
handy --cancel                  # Cancel the current operation
```

**Startup flags:**

```bash
handy --start-hidden            # Start without showing the main window
handy --no-tray                 # Start without the system tray icon
handy --debug                   # Enable debug mode with verbose logging
handy --help                    # Show all available flags
```

### Transcription hook

Advanced users on macOS can rewrite text right before Handy pastes it. Put an executable at `hooks/transcription` in Handy's app data folder (`~/Library/Application Support/com.pais.handy/` on macOS). Handy writes the text to its stdin, after any LLM post-processing, and pastes its stdout. One trailing newline is removed, and empty output pastes nothing. If the hook fails or runs longer than 30 seconds, the original text is pasted.

The hook doesn't get your shell's `PATH`: on macOS, Handy started from the Dock or Finder only sees `/usr/bin:/bin:/usr/sbin:/sbin`. Use absolute paths for anything else, such as `/opt/homebrew/bin/opencc`.

Example that prefixes `#` when Terminal is the frontmost app (macOS):

```bash
mkdir -p ~/Library/Application\ Support/com.pais.handy/hooks
cd ~/Library/Application\ Support/com.pais.handy/hooks
cat > transcription << 'EOF'
#!/bin/bash
app=$(osascript -e 'tell application "System Events" to get name of first application process whose frontmost is true')
if [ "$app" = "Terminal" ]; then echo "# $(cat)"; else cat; fi
EOF
chmod +x transcription
```

## Known Issues & Current Limitations

This project is actively being developed and has some [known issues](https://github.com/cjpais/Handy/issues). We believe in transparency about the current state:

### Bluetooth Headset Microphones (macOS)

Using a Bluetooth headset microphone on macOS may temporarily reduce playback quality or volume while recording because Bluetooth switches to bidirectional audio. Keep your headphones as the output device and select your Mac's built-in or an external microphone in Handy to avoid this.

### fn and Globe Key Shortcuts (macOS)

Shortcuts that include the `fn` (Globe) key **only work on Apple keyboards** — your Mac's built-in keyboard or an Apple external keyboard. They will never trigger on a third-party keyboard, even while it is connected to the same Mac.

This is a hardware limitation rather than a Handy bug. `fn` is not part of the standard USB HID keyboard specification: Apple reports it through a vendor-specific usage that macOS honors only from Apple devices, while third-party keyboards handle their `Fn` key entirely in firmware and send nothing to the computer. There is no event for Handy to listen for.

If you switch between a MacBook keyboard and an external one, pick a shortcut built from standard modifiers (`ctrl`, `option`, `shift`, `command`) or a regular key instead.

## Troubleshooting

### Previous Clipboard Content Is Pasted Instead of the Transcription

If the transcription is correct in **History** but Handy inserts text you copied earlier, the receiving app may be reading the clipboard after Handy restores your previous clipboard contents:

1. Open **Advanced** in Handy's settings window and review **Clipboard Handling** (e.g., switch to **Copy to Clipboard** if an app drops automated paste) and **Paste Method**.
2. Press `Cmd+Shift+D` to reveal **Debug** and inspect recent logs or active notices.
3. If the problem persists, include your Handy version, macOS version, receiving application, and paste method when reporting an issue (redacting any private dictated text from logs).

### Manual Model Installation (For Proxy Users or Network Restrictions)

If you're behind a proxy, firewall, or in a restricted network environment where Handy cannot download models automatically, you can manually download and install them. The URLs are publicly accessible from any browser.

#### Step 1: Locate App Data Directory

- **macOS**: `~/Library/Application Support/com.pais.handy/`

#### Step 2: Create Models Directory

Inside your app data directory, create a `models` folder if it doesn't already exist:

```bash
mkdir -p ~/Library/Application\ Support/com.pais.handy/models

```

#### Step 3: Download Model Files

Download the models you want from below

**Whisper Models (single .bin files):**

- Small (487 MB): `https://blob.handy.computer/ggml-small.bin`
- Medium (492 MB): `https://blob.handy.computer/whisper-medium-q4_1.bin`
- Turbo (1600 MB): `https://blob.handy.computer/ggml-large-v3-turbo.bin`
- Large (1100 MB): `https://blob.handy.computer/ggml-large-v3-q5_0.bin`

**Parakeet Unified EN 0.6B (single `.gguf` file, recommended):**

- Q8_0 (731 MB): `https://huggingface.co/handy-computer/parakeet-unified-en-0.6b-gguf/resolve/main/parakeet-unified-en-0.6b-Q8_0.gguf`

#### Step 4: Install Models

**For Whisper Models (.bin files):**

Simply place the `.bin` file directly into the `models` directory:

```
{app_data_dir}/models/
├── ggml-small.bin
├── whisper-medium-q4_1.bin
├── ggml-large-v3-turbo.bin
└── ggml-large-v3-q5_0.bin
```

**For GGUF Models (.gguf files):**

Place the `.gguf` file directly into the `models` directory, exactly like the Whisper `.bin` files above. Handy also picks up models already present in the shared Hugging Face cache (`~/.cache/huggingface/hub`), so a copy downloaded by another tool works without being moved.

**Important Notes:**

- Do not rename the `.bin` or `.gguf` files—use the exact filenames from the download URLs
- After placing the files, restart Handy to detect the new models

#### Step 5: Verify Installation

1. Restart Handy
2. Open Settings → Models
3. Your manually installed models should now appear as "Downloaded"
4. Select the model you want to use and test transcription

### Custom Whisper Models

Handy can auto-discover custom Whisper GGML models placed in the `models` directory. This is useful for users who want to use fine-tuned or community models not included in the default model list.

**How to use:**

1. Obtain a Whisper model in GGML `.bin` format (e.g., from [Hugging Face](https://huggingface.co/models?search=whisper%20ggml))
2. Place the `.bin` file in your `models` directory (see paths above)
3. Restart Handy to discover the new model
4. The model will appear in the "Custom Models" section of the Models settings page

**Important:**

- Community models are user-provided and may not receive troubleshooting assistance
- The model must be a valid Whisper GGML format (`.bin` file)
- Model name is derived from the filename (e.g., `my-custom-model.bin` → "My Custom Model")

### How to Contribute

1. **Check existing issues** at [github.com/dadg-tech/Handy/issues](https://github.com/dadg-tech/Handy/issues)
2. **Fork the repository** and create a feature branch
3. **Run `./scripts/check.sh`** and test the signed macOS app bundle (`./scripts/build-macos.sh debug`)
4. **Submit a pull request** with a clear description of changes

See [AGENTS.md](AGENTS.md) and [CONTRIBUTING.md](CONTRIBUTING.md) for architecture notes and contributor guidelines. Upstream Handy lives at [cjpais/Handy](https://github.com/cjpais/Handy).

## Related Projects

- **[Handy CLI](https://github.com/cjpais/handy-cli)** - The original Python command-line version
- **[handy.computer](https://handy.computer)** - Project website with demos and documentation

## License

MIT License - see [LICENSE](LICENSE) file for details.

Handy is open-source software, but the Handy name, logo, icon, and brand assets are not open-source. Unofficial forks, rewrites, and redistributions must use their own branding and must not imply endorsement or affiliation.

## Acknowledgments

- **Whisper** by OpenAI for the speech recognition model
- **ggml** for an amazing cross-platform tensor library
- **Silero** for great lightweight VAD
- **Community contributors** helping make Handy better

