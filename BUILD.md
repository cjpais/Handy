# Build Handy for macOS

Use macOS 15 or later, Xcode with Swift 6 and the macOS 15 SDK or newer, stable Rust (including `rustfmt` and `clippy`), and CMake (`brew install cmake`). Run commands from the repository root. Builds target the host architecture.

```sh
./scripts/check.sh             # Validate metadata, format, lint and test Rust; test Swift
./scripts/build-macos.sh debug
open backend/target/debug/Handy.app
```

For a release build, run `./scripts/build-macos.sh`. Open `backend/target/release/Handy.app` rather than running either executable in isolation. The SwiftPM `HandyUI` executable launches `handy-engine` beside it in `Contents/MacOS`.

The bundle includes Marimba and Pop feedback sounds (FLAC) and the checked-in Silero VAD model in `Contents/Resources/resources`. The Custom theme still reads `custom_start.wav` and `custom_stop.wav` from the app data directory.

With [mise](https://mise.jdx.dev/), review `mise.toml`, then run `mise trust`, `mise install`, and `mise run setup`. Use `mise run dev` to build and open the debug app, `mise run test` for both test suites, `mise run check` for all checks, and `mise run build` for the release bundle.

Release builds keep UI crash symbols in `backend/target/release/HandyUI.dSYM` outside the signed app. Archive it with the corresponding build for symbolication.

## SwiftUI preview in T3 Code

Run `./scripts/preview.py` from the repository root with Python 3.9+ and Swift 6.
Open `http://127.0.0.1:18425/` in T3's right browser panel. Set `HANDY_PREVIEW_PORT`
to choose another local port. Stop the preview with Control-C.

Click the sidebar or choose a screen from the toolbar. Use **Tall window** to inspect
long settings pages and **100%** for native sizing. Theme, language, HUD and sidebar
layout changes stay in the preview. To keep a layout, edit the defaults in
`macos-ui/Sources/HandyUI/MainWindow/MainWindowView.swift` and reset the sliders.

Choose **HUD · Motion preview** for a 5.4-second loop of the native notch,
voice orb, waveform and live text. It takes a few seconds to render using
sample events. Reduce Motion keeps the sample still. The screen picker also
includes individual Voice Studio states, the menu bar popover and a diagram.

The tool watches Swift sources and the package manifest. It builds a separate
ad-hoc signed app in `macos-ui/.build/preview` and renders SwiftUI frames using
sample data without launching the Rust engine. Only the preview controls and
navigation respond to clicks. Changes rebuild automatically. If a build fails,
the last frame stays visible and the terminal shows the compiler output.

## Faster local builds

`./scripts/build-macos.sh` and `./scripts/check.sh` run Rust and Swift compilation in parallel, use `ninja` when installed (`brew install ninja`), and cache the compiled `transcribe-cpp` native libraries under `~/Library/Caches/com.pais.handy/transcribe-cpp`. Set `HANDY_NO_TRANSCRIBE_CACHE=1` to bypass that cache.

If you work across multiple git worktrees, keep per-worktree build directories (`backend/target` and `macos-ui/.build`) so concurrent builds cannot overwrite each other's executables, and share compilation results with `sccache`:

```sh
brew install ninja sccache
export RUSTC_WRAPPER="$(command -v sccache)"
```

When `RUSTC_WRAPPER` points to `sccache`, the build scripts also set `CMAKE_C_COMPILER_LAUNCHER` and `CMAKE_CXX_COMPILER_LAUNCHER` to `sccache`.

## Local installation

Quit Handy before installation. `./scripts/install-local.sh` (or `mise run install`) builds, verifies, installs and opens `/Applications/Handy.app`. It saves the first previous installation as `/Applications/Handy.orig.app`.

The installer prefers an Apple Development certificate, then `Handy Local Dev`. To select another identity, use the exact name from `security find-identity -v -p codesigning`:

```sh
HANDY_SIGN_IDENTITY='Handy Local Dev' ./scripts/install-local.sh
```

Without a certificate, explicitly opt in to `HANDY_ALLOW_ADHOC=1 ./scripts/install-local.sh`. The build script alone signs ad hoc by default. Ad-hoc rebuilds may need fresh Microphone and Accessibility grants. If Accessibility appears enabled but no longer works, quit Handy, run `tccutil reset Accessibility com.pais.handy`, reopen the installed app and grant access again.

## Optional LocalEditor on Apple Silicon

Run `bash services/handy-ru-mlx/install.sh` (or `mise run install:editor`) to download GigaAM and Qwen and register the per-user LaunchAgent. Repeat after changing the editor or hooks. See [dictation contexts and live translation](services/handy-ru-mlx/README.md).

The editor and transcription hook come from [handy-ru-mlx at 89e52cf](https://github.com/dadg-tech/handy-ru-mlx/tree/89e52cf5d3a238d86e513c7d68a7b10ba9748683), under its [MIT license](services/handy-ru-mlx/LICENSE).

## Distribution

The macOS check workflow compiles the update UI without signing credentials. The manual release workflow requires a base64 Developer ID Application PKCS#12 certificate (`APPLE_CERTIFICATE`), `APPLE_CERTIFICATE_PASSWORD`, `KEYCHAIN_PASSWORD`, `APPLE_ID`, an app-specific `APPLE_ID_PASSWORD`, and `APPLE_TEAM_ID`. It signs the engine before the app, notarizes and staples the bundle, then creates a draft GitHub release using the version in `backend/Cargo.toml`.

The **macOS release** workflow defaults to the standard macOS 15 arm64 runner. If GitHub cannot assign it, wait until the run ends, check for an existing release draft, then use **Run workflow** with the macOS 26 option. Both runners target macOS 15 and use the same Apple and Sparkle signing steps. Both depend on GitHub arm64 capacity.

### Sparkle updates (Apple Silicon)

1. Once per product, on a trusted Mac, run `HANDY_ENABLE_UPDATES=1 swift package --package-path macos-ui resolve`, then `macos-ui/.build/artifacts/sparkle/Sparkle/bin/generate_keys`. Keep the private key in Keychain and back it up securely. Set the GitHub Actions variable `SPARKLE_PUBLIC_KEY` to the printed public key, and the secret `SPARKLE_PRIVATE_KEY` to the exported private key (see [Sparkle signing](https://sparkle-project.org/documentation/#eddsa-ed25519-signatures)). Never commit the export. Reuse this pair across releases.
2. Bump the version in `backend/Cargo.toml` and update the lockfile. The manual workflow enables `HANDY_ENABLE_UPDATES=1`, sets `HANDY_SPARKLE_PUBLIC_KEY`, and signs Sparkle's helpers and framework with the app's Developer ID before notarization. Default local builds omit Sparkle to preserve library validation under ad-hoc signing.
3. Review the draft ZIP and signed `appcast.xml` together. The feed embeds generated release notes and points to the versioned ZIP; editing the GitHub description won't change it. Never edit the signed files. Only a published **Latest** release is served at the app's feed URL; keep both assets on every stable release.

**Mac smoke test:** Install an older update-enabled build in Applications. In About, toggle automatic checks off, reopen Handy and verify the setting persists. Click Update, check the newer version and notes, cancel, then repeat and install. After relaunch verify the new version, existing history and dictation, and that a second check reports no update. Re-enable automatic checks. A draft alone cannot drive this test.
