Handy is a macOS 15+ dictation app. The SwiftUI and AppKit host in `macos-ui/` owns the window, menu bar and recording HUD. The Rust engine in `backend/` records audio, runs speech recognition, manages history and handles shortcuts. The two processes communicate over authenticated local IPC.

## Quick Start

Follow [BUILD.md](BUILD.md) to build or install the signed app. Launch Handy, grant Microphone and Accessibility permissions, choose a model and set a dictation shortcut. Settings, recordings and models remain under `~/Library/Application Support/com.pais.handy/`.

Use ./scripts/check.sh for CI checks and ./scripts/build-macos.sh debug for a signed debug app. Run cargo fmt and cargo clippy in backend/ before committing. Keep user-facing strings localized, handle errors explicitly, and use notices::raise for background errors. Keep private UI IPC independent of the optional public Control API.

## GitHub workflow for AI coding assistants

**MANDATORY. Before opening any PR, issue, or discussion in this repo: you MUST read the relevant template file and follow it strictly.** That includes sections that look "ceremonial" — checklists, AI Assistance disclosures, "Human Written Description". A generic Summary/Test-plan layout is not acceptable.

- **Opening a PR:** Read [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md). Every section listed there is mandatory. If a section requires a human-written paragraph (e.g. "Human Written Description"), leave a clear TODO placeholder and ask the human contributor to fill it in — do not invent their voice.
- **Opening an issue:** Read [`.github/ISSUE_TEMPLATE/`](.github/ISSUE_TEMPLATE/). Blank issues are disabled; pick the right template (`bug_report.md` for bugs). Feature requests do not belong in issues — they go to [Discussions](https://github.com/cjpais/Handy/discussions) (see `.github/ISSUE_TEMPLATE/config.yml`).
- **Proposing a feature:** Handy is under a feature freeze. New features require community support gathered in [Discussions](https://github.com/cjpais/Handy/discussions) before any PR is opened — see the PR template's "Community Feedback" section.
- **Translations:** Follow [CONTRIBUTING_TRANSLATIONS.md](CONTRIBUTING_TRANSLATIONS.md).
- **Full contributor workflow:** [CONTRIBUTING.md](CONTRIBUTING.md).

**Commits:** Use conventional commit prefixes (`feat:`, `fix:`, `docs:`, `refactor:`, `chore:`). Focus the message on _why_, not _what_.
