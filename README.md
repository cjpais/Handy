# Handy

A lightweight native macOS dictation and voice-assistant app (SwiftUI + Rust).

This is a macOS 15+ native fork of [cjpais/Handy](https://github.com/cjpais/Handy) that replaces the original Tauri/React stack with a SwiftUI host and a pure Rust engine for local speech-to-text, history, global shortcuts, post-processing, and Voice Studio.

> Prebuilt releases target macOS 15 (Sequoia) or later on Apple Silicon.

## Install

### Homebrew

```sh
brew tap dadg-tech/tap
brew install --cask dadg-tech/tap/handy
```

Releases are currently ad-hoc signed. If macOS blocks the first launch:

```sh
xattr -cr /Applications/Handy.app
```

### Download

Grab the latest archive from [Releases](https://github.com/dadg-tech/Handy/releases), unzip, and move `Handy.app` to `/Applications`.

### Build from source

See [BUILD.md](BUILD.md).

## First launch

Open Handy, grant **Microphone** and **Accessibility** permissions, pick a model, and set a dictation shortcut. Data and models are stored in `~/Library/Application Support/com.pais.handy/`.

## Dictation and recordings

- In **Advanced**, adjust media playback while recording, set a pause threshold for **Insert on Pause**, or customize filler words. **Post-Processing** controls which app context and recent dictations the editor receives.
- In **Automation**, set app-specific models, vocabulary and formatting. Voice commands are optional.
- In **History**, select transcript text to teach Handy a correction or compare installed models on the same recording. Drop files or folders to transcribe them in batches. Watching a folder automatically queues new recordings. Export text or Markdown, or use a model with timestamps for seeking and SRT or VTT subtitles.
- In **Meetings**, grant microphone and system audio access to record both sides of a conversation. Review the speaker labels before assigning names. Generating notes sends the transcript to your configured provider after confirmation.

Transcription is local by default. Enabling **HTTP transcription** sends audio, including imported files and meetings, to the configured server. With **Insert on Pause**, uploads can start while you are still speaking. Canceling cannot recall audio already sent. Use HTTPS for remote servers. The optional transcription key is stored in local settings, not Keychain.

## License

MIT — see [LICENSE](LICENSE).
