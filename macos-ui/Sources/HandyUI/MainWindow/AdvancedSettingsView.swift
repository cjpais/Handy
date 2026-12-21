import SwiftUI

/// Local state for the Advanced section. Kept off SwiftUI `@State` macros so
/// Command Line Tools builds keep working.
@MainActor
@Observable
final class AdvancedState {
    var settings: PhaseN3Settings?
    var lastError: String?
    var historyLimitDraft = ""
    var controlApiPortDraft = ""
    private var settingsSequence: UInt64 = 0

    func refresh(client: ControlApiClient) async {
        settingsSequence &+= 1
        let sequence = settingsSequence
        do {
            let loaded = try await client.getPhaseN3Settings()
            guard sequence == settingsSequence else { return }
            settings = loaded
            historyLimitDraft = String(loaded.historyLimit)
            controlApiPortDraft = String(loaded.controlApiPort)
            lastError = nil
        } catch {
            guard sequence == settingsSequence else { return }
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    @discardableResult
    func patch(_ fields: [String: PhaseN3JSONValue], client: ControlApiClient) async -> PhaseN3Settings? {
        settingsSequence &+= 1
        let sequence = settingsSequence
        do {
            let updated = try await client.patchPhaseN3Settings(PhaseN3SettingsPatch(fields))
            guard sequence == settingsSequence else { return settings }
            settings = updated
            lastError = nil
            return updated
        } catch {
            guard sequence == settingsSequence else { return nil }
            lastError = MainWindowModel.errorMessage(error)
            return nil
        }
    }

    func saveHistoryLimit(client: ControlApiClient) async {
        let trimmed = historyLimitDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let value = Int(trimmed), value >= 0 else {
            lastError = "History limit must be a whole number."
            return
        }
        if let updated = await patch(["history_limit": .int(value)], client: client) {
            historyLimitDraft = String(updated.historyLimit)
        }
    }

    func saveControlAPIPort(client: ControlApiClient) async {
        let trimmed = controlApiPortDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let value = Int(trimmed), (1...65535).contains(value) else {
            lastError = "Control API port must be between 1 and 65535."
            return
        }
        if let updated = await patch(["control_api_port": .int(value)], client: client) {
            controlApiPortDraft = String(updated.controlApiPort)
        }
    }
}

struct AdvancedSettingsView: View {
    @Environment(\.strings) private var t
    @Environment(\.roseSnapshot) private var snapshot
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    @ViewState private var state: AdvancedState

    init(
        model: MainWindowModel,
        client: ControlApiClient,
        state: AdvancedState = AdvancedState()
    ) {
        self.model = model
        self.client = client
        _state = State(initialValue: state)
    }

    var body: some View {
        VStack(spacing: 0) {
            if let error = state.lastError, !error.isEmpty {
                errorBanner(error)
                Divider()
            }
            RoseSettingsPage {
                audioSection
                clipboardSection
                controlAPISection
            }

        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task {
            guard !snapshot else { return }
            await state.refresh(client: client)
        }
    }

    // MARK: - Transcription & Audio

    private var audioSection: some View {
        RoseSectionCard {
            toggleRow(
                t("Voice Activity Detection"),
                key: "vad_enabled",
                value: state.settings?.vadEnabled ?? true
            )
            RoseMenuPickerRow(
                t("VAD Backend"),
                selection: pickerBinding(
                    key: "vad_backend",
                    current: state.settings?.vadBackend ?? "silero"
                )
            ) {
                Text("Silero").tag("silero")
                Text("Earshot").tag("earshot")
            }
            toggleRow(
                t("Long-Form Chunking"),
                key: "long_form_chunking",
                value: state.settings?.longFormChunking ?? true
            )
            toggleRow(
                t("Lazy Stream Close"),
                key: "lazy_stream_close",
                value: state.settings?.lazyStreamClose ?? false
            )
            toggleRow(
                t("AirPods Mode"),
                key: "airpods_mode",
                value: state.settings?.airpodsMode ?? false
            )
            toggleRow(
                t("Filler Word Removal"),
                key: "filler_word_removal_enabled",
                value: state.settings?.fillerWordRemovalEnabled ?? true
            )
            toggleRow(
                t("Append Trailing Space"),
                key: "append_trailing_space",
                value: state.settings?.appendTrailingSpace ?? false
            )
        } header: {
            Text(t("Transcription & Audio"))
        } footer: {
            Text(t("AirPods Mode moves a Bluetooth headset to this Mac while recording. Long-form chunking decodes long audio in chunks cut at pauses."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    // MARK: - Clipboard & Paste

    private var clipboardSection: some View {
        RoseSectionCard {
            RoseMenuPickerRow(
                t("Clipboard Handling"),
                selection: pickerBinding(
                    key: "clipboard_handling",
                    current: state.settings?.clipboardHandling ?? "dont_modify"
                )
            ) {
                Text(t("Don't Modify")).tag("dont_modify")
                Text(t("Copy to Clipboard")).tag("copy_to_clipboard")
                Text(t("Copy on Failure")).tag("copy_on_failure")
            }

            RoseMenuPickerRow(t("Paste Method"), selection: pasteMethodBinding) {
                Text("Ctrl+V").tag("ctrl_v")
                Text(t("Direct")).tag("direct")
                Text(t("None")).tag("none")
                Text("Shift+Insert").tag("shift_insert")
                Text("Ctrl+Shift+V").tag("ctrl_shift_v")
                if state.settings?.pasteMethod == "external_script" {
                    Text(t("External Script (configured locally)")).tag("external_script")
                }
            }

            RoseSettingRow(title: t("History Limit")) {
                HStack(spacing: 8) {
                    TextField(t("History Limit"), text: $state.historyLimitDraft, prompt: Text("5"))
                        .modifier(RoseTextFieldStyle())
                        .frame(width: 86)
                        .monospacedDigit()
                        .onSubmit {
                            Task { await state.saveHistoryLimit(client: client) }
                        }
                    Button(t("Apply")) {
                        Task { await state.saveHistoryLimit(client: client) }
                    }
                    .controlSize(.small)
                    .disabled(state.historyLimitDraft == String(state.settings?.historyLimit ?? -1))
                }
            }

            RoseMenuPickerRow(
                t("Recording Retention"),
                selection: pickerBinding(
                    key: "recording_retention_period",
                    current: state.settings?.recordingRetentionPeriod ?? "preserve_limit"
                )
            ) {
                Text(t("Never Delete")).tag("never")
                Text(t("Preserve History Limit")).tag("preserve_limit")
                Text(t("3 Days")).tag("days3")
                Text(t("2 Weeks")).tag("weeks2")
                Text(t("3 Months")).tag("months3")
            }

            toggleRow(
                t("RAM-Only Privacy Mode"),
                key: "privacy_mode_ram_only",
                value: state.settings?.privacyModeRamOnly ?? false
            )
            toggleRow(
                t("Redact Secrets Before LLM"),
                key: "redact_secrets_before_llm",
                value: state.settings?.redactSecretsBeforeLlm ?? true
            )
        } header: {
            Text(t("Clipboard & Privacy"))
        } footer: {
            Text(t("RAM-only mode keeps recordings and transcripts in memory. Redaction strips credentials and secrets before text is sent to a post-processing provider."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private var pasteMethodBinding: Binding<String> {
        Binding(
            get: { state.settings?.pasteMethod ?? "ctrl_v" },
            set: { value in
                guard value != "external_script" else { return }
                Task {
                    await state.patch(["paste_method": .string(value)], client: client)
                    await model.refreshSettings(client: client)
                }
            }
        )
    }

    // MARK: - Control API & Window

    private var controlAPISection: some View {
        RoseSectionCard {
            toggleRow(
                t("Enable Control API"),
                key: "control_api_enabled",
                value: state.settings?.controlApiEnabled ?? true
            )

            RoseSettingRow(title: t("Control API Port")) {
                HStack(spacing: 8) {
                    TextField(t("Control API Port"), text: $state.controlApiPortDraft, prompt: Text("18423"))
                        .modifier(RoseTextFieldStyle())
                        .frame(width: 86)
                        .monospacedDigit()
                        .onSubmit {
                            Task { await state.saveControlAPIPort(client: client) }
                        }
                    Button(t("Apply")) {
                        Task { await state.saveControlAPIPort(client: client) }
                    }
                    .controlSize(.small)
                    .disabled(state.controlApiPortDraft == String(state.settings?.controlApiPort ?? -1))
                }
            }
            Text(t("Changing the Control API port takes effect after restarting Handy."))
                .font(.caption)
                .foregroundStyle(.secondary)

            RoseMenuPickerRow(
                t("HUD Renderer"),
                selection: pickerBinding(
                    key: "hud_renderer",
                    current: state.settings?.hudRenderer ?? "native_hud"
                )
            ) {
                Text(t("Native macOS HUD")).tag("native_hud")
                Text(t("WebView Overlay")).tag("webview")
            }

            toggleRow(
                t("Lazy Main Window"),
                key: "lazy_main_window",
                value: state.settings?.lazyMainWindow ?? false
            )
        } header: {
            Text(t("Control API & Window"))
        } footer: {
            Text(t("The Control API exposes the authenticated loopback automation endpoint. The HUD Renderer selects the native macOS HUD or the WebView overlay."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    // MARK: - Shared rows

    private func toggleRow(_ title: String, key: String, value: Bool) -> some View {
        RoseToggleRow(title: title, isOn: Binding(
            get: { value },
            set: { newValue in
                Task {
                    await state.patch([key: .bool(newValue)], client: client)
                    await model.refreshSettings(client: client)
                }
            }
        ))
    }

    private func pickerBinding(key: String, current: String) -> Binding<String> {
        Binding(
            get: { current },
            set: { value in
                Task {
                    await state.patch([key: .string(value)], client: client)
                    await model.refreshSettings(client: client)
                }
            }
        )
    }

    private func errorBanner(_ error: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(RoseGlass.amber)
            Text(t(error))
                .font(.callout)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            Button(t("Dismiss")) {
                state.lastError = nil
            }
            .buttonStyle(.plain)
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoseGlass.amber.opacity(0.10))
    }
}
