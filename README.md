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

## License

MIT — see [LICENSE](LICENSE).
