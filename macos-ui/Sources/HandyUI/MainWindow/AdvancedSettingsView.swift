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

    func refresh(client: ControlApiClient) async {
        do {
            let loaded = try await client.getPhaseN3Settings()
            settings = loaded
            historyLimitDraft = String(loaded.historyLimit)
            controlApiPortDraft = String(loaded.controlApiPort)
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    @discardableResult
    func patch(_ fields: [String: PhaseN3JSONValue], client: ControlApiClient) async -> PhaseN3Settings? {
        do {
            let updated = try await client.patchPhaseN3Settings(PhaseN3SettingsPatch(fields))
            settings = updated
            lastError = nil
            return updated
        } catch {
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
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    @Bindable var state: AdvancedState

    init(
        model: MainWindowModel,
        client: ControlApiClient,
        state: AdvancedState = AdvancedState()
    ) {
        self.model = model
        self.client = client
        self.state = state
    }

    var body: some View {
        VStack(spacing: 0) {
            if let error = state.lastError, !error.isEmpty {
                errorBanner(error)
                Divider()
            }
            Form {
                audioSection
                clipboardSection
                controlAPISection
            }
            .formStyle(.grouped)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task {
            await state.refresh(client: client)
        }
    }

    // MARK: - Transcription & Audio

    private var audioSection: some View {
        Section {
            toggleRow(
                "Voice Activity Detection",
                key: "vad_enabled",
                value: state.settings?.vadEnabled ?? true
            )
            Picker(
                "VAD Backend",
                selection: pickerBinding(
                    key: "vad_backend",
                    current: state.settings?.vadBackend ?? "silero"
                )
            ) {
                Text("Silero").tag("silero")
                Text("Earshot").tag("earshot")
            }
            .pickerStyle(.menu)
            toggleRow(
                "Long-Form Chunking",
                key: "long_form_chunking",
                value: state.settings?.longFormChunking ?? true
            )
            toggleRow(
                "Lazy Stream Close",
                key: "lazy_stream_close",
                value: state.settings?.lazyStreamClose ?? false
            )
            toggleRow(
                "AirPods Mode",
                key: "airpods_mode",
                value: state.settings?.airpodsMode ?? false
            )
            toggleRow(
                "Filler Word Removal",
                key: "filler_word_removal_enabled",
                value: state.settings?.fillerWordRemovalEnabled ?? true
            )
            toggleRow(
                "Append Trailing Space",
                key: "append_trailing_space",
                value: state.settings?.appendTrailingSpace ?? false
            )
        } header: {
            Text("Transcription & Audio")
        } footer: {
            Text("AirPods Mode moves a Bluetooth headset to this Mac while recording. Long-form chunking decodes long audio in chunks cut at pauses.")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    // MARK: - Clipboard & Paste

    private var clipboardSection: some View {
        Section {
            Picker(
                "Clipboard Handling",
                selection: pickerBinding(
                    key: "clipboard_handling",
                    current: state.settings?.clipboardHandling ?? "dont_modify"
                )
            ) {
                Text("Don't Modify").tag("dont_modify")
                Text("Copy to Clipboard").tag("copy_to_clipboard")
                Text("Copy on Failure").tag("copy_on_failure")
            }
            .pickerStyle(.menu)

            Picker("Paste Method", selection: pasteMethodBinding) {
                Text("Ctrl+V").tag("ctrl_v")
                Text("Direct").tag("direct")
                Text("None").tag("none")
                Text("Shift+Insert").tag("shift_insert")
                Text("Ctrl+Shift+V").tag("ctrl_shift_v")
                if state.settings?.pasteMethod == "external_script" {
                    Text("External Script (configured locally)").tag("external_script")
                }
            }
            .pickerStyle(.menu)

            LabeledContent("History Limit") {
                HStack(spacing: 8) {
                    TextField("5", text: $state.historyLimitDraft)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 90)
                        .monospacedDigit()
                        .onSubmit {
                            Task { await state.saveHistoryLimit(client: client) }
                        }
                    Button("Apply") {
                        Task { await state.saveHistoryLimit(client: client) }
                    }
                    .controlSize(.small)
                    .disabled(state.historyLimitDraft == String(state.settings?.historyLimit ?? -1))
                }
            }

            Picker(
                "Recording Retention",
                selection: pickerBinding(
                    key: "recording_retention_period",
                    current: state.settings?.recordingRetentionPeriod ?? "preserve_limit"
                )
            ) {
                Text("Never Delete").tag("never")
                Text("Preserve History Limit").tag("preserve_limit")
                Text("3 Days").tag("days3")
                Text("2 Weeks").tag("weeks2")
                Text("3 Months").tag("months3")
            }
            .pickerStyle(.menu)

            toggleRow(
                "RAM-Only Privacy Mode",
                key: "privacy_mode_ram_only",
                value: state.settings?.privacyModeRamOnly ?? false
            )
            toggleRow(
                "Redact Secrets Before LLM",
                key: "redact_secrets_before_llm",
                value: state.settings?.redactSecretsBeforeLlm ?? true
            )
        } header: {
            Text("Clipboard & Privacy")
        } footer: {
            Text("RAM-only mode keeps recordings and transcripts in memory. Redaction strips credentials and secrets before text is sent to a post-processing provider.")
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
        Section {
            toggleRow(
                "Enable Control API",
                key: "control_api_enabled",
                value: state.settings?.controlApiEnabled ?? true
            )

            LabeledContent("Control API Port") {
                HStack(spacing: 8) {
                    TextField("18423", text: $state.controlApiPortDraft)
                        .textFieldStyle(.roundedBorder)
                        .frame(width: 100)
                        .monospacedDigit()
                        .onSubmit {
                            Task { await state.saveControlAPIPort(client: client) }
                        }
                    Button("Apply") {
                        Task { await state.saveControlAPIPort(client: client) }
                    }
                    .controlSize(.small)
                    .disabled(state.controlApiPortDraft == String(state.settings?.controlApiPort ?? -1))
                }
            }
            Text("Changing the Control API port takes effect after restarting Handy.")
                .font(.caption)
                .foregroundStyle(.secondary)

            Picker(
                "HUD Renderer",
                selection: pickerBinding(
                    key: "hud_renderer",
                    current: state.settings?.hudRenderer ?? "webview"
                )
            ) {
                Text("Native macOS HUD").tag("native_hud")
                Text("WebView Overlay").tag("webview")
            }
            .pickerStyle(.menu)

            toggleRow(
                "Lazy Main Window",
                key: "lazy_main_window",
                value: state.settings?.lazyMainWindow ?? false
            )
        } header: {
            Text("Control API & Window")
        } footer: {
            Text("The Control API exposes the authenticated loopback automation endpoint. The HUD Renderer selects the native macOS HUD or the WebView overlay.")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    // MARK: - Shared rows

    private func toggleRow(_ title: String, key: String, value: Bool) -> some View {
        Toggle(title, isOn: Binding(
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
                .foregroundStyle(.orange)
            Text(error)
                .font(.callout)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            Button("Dismiss") {
                state.lastError = nil
            }
            .buttonStyle(.plain)
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.orange.opacity(0.10))
    }
}
