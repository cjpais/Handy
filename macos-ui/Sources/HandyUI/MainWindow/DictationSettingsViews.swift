import SwiftUI

struct DictationSettingsView: View {
    private static let pauseUploadDisclosure = "When HTTP transcription and Insert on Pause are both enabled, Handy uploads audio during recording at pauses. Canceling cannot recall audio already sent."

    @Environment(\.strings) private var t
    @ViewState private var confirmingInsertOnPause = false
    let state: DictationSettingsState
    let client: ControlApiClient
    let section: MainWindowSection

    var body: some View {
        if let error = state.error {
            HStack {
                Text(t(error)).foregroundStyle(RoseGlass.amber)
                Spacer()
                Button(t("Refresh")) { Task { await state.refresh(client: client) } }
                    .disabled(state.saving)
            }
            .font(.callout)
        }
        if let settings = state.settings {
            Group {
                if section == .advanced {
                    recording(settings)
                    fillerWords(settings)
                    http(settings)
                } else {
                    context(settings)
                    editPrompt(settings)
                }
            }
            .disabled(state.saving)
        }
    }

    private func recording(_ settings: ExtendedSettings) -> some View {
        let volume = String(Int((settings.audioDuckingLevel * 100).rounded()))
        return RoseSectionCard {
            toggle("Pause Media While Recording", settings.pauseMediaWhileRecording) {
                ["pause_media_while_recording": .bool($0)]
            }
            toggle("Lower Output Volume While Recording", settings.audioDuckingEnabled) {
                ["audio_ducking_enabled": .bool($0)]
            }
            .disabled(settings.muteWhileRecording)
            numberRow("Recording Volume (%)", draft: draft(\.duckingPercent, fallback: volume), range: 0...100) {
                let pending = state.duckingPercent
                if await state.save(["audio_ducking_level": .double(Double($0) / 100)], client: client),
                   state.duckingPercent == pending {
                    state.duckingPercent = nil
                }
            }
            .disabled(!settings.audioDuckingEnabled || settings.muteWhileRecording)
            if settings.muteWhileRecording {
                note("Mute While Recording takes priority over lowering volume.")
            }
            note("Pausing media works independently of lowering volume.")
            RoseToggleRow(title: t("Insert on Pause"), isOn: Binding(
                get: { settings.midRecordingPartialSend },
                set: { enabled in
                    if enabled {
                        confirmingInsertOnPause = true
                    } else {
                        Task { await state.save(["mid_recording_partial_send": .bool(false)], client: client) }
                    }
                }
            ))
            numberRow("Pause Duration (ms)", draft: draft(\.pauseMs, fallback: String(settings.partialSendPauseMs)),
                      range: 400...5000) {
                let pending = state.pauseMs
                if await state.save(["partial_send_pause_ms": .int($0)], client: client), state.pauseMs == pending {
                    state.pauseMs = nil
                }
            }
            .disabled(!settings.midRecordingPartialSend)
        } header: {
            Text(t("While Recording"))
        } footer: {
            note("Insert on Pause replaces live preview during dictation. Text already inserted in the target app stays there if you cancel.")
        }
        .alert(t("Enable Insert on Pause?"), isPresented: $confirmingInsertOnPause) {
            Button(t("Enable")) {
                Task { await state.save(["mid_recording_partial_send": .bool(true)], client: client) }
            }
            Button(t("Cancel"), role: .cancel) {}
        } message: {
            Text(t(Self.pauseUploadDisclosure))
        }
    }

    private func fillerWords(_ settings: ExtendedSettings) -> some View {
        RoseSectionCard {
            note(settings.customFillerWords == nil ? "Using built-in filler words." : "Using your custom filler words.")
            editor("Custom Filler Words", draft(\.fillerWords, fallback: settings.customFillerWords?.joined(separator: "\n") ?? ""),
                   height: 66)
            HStack {
                Button(t("Save Custom List")) {
                    let value = state.fillerWords ?? settings.customFillerWords?.joined(separator: "\n") ?? ""
                    Task {
                        if await state.save(DictationSettingsState.fillerPatch(value), client: client) {
                            state.fillerWords = nil
                        }
                    }
                }
                Button(t("Use Default")) {
                    Task {
                        if await state.save(DictationSettingsState.fillerPatch(nil), client: client) {
                            state.fillerWords = nil
                        }
                    }
                }
                .disabled(settings.customFillerWords == nil && state.fillerWords == nil)
            }
        } header: {
            Text(t("Custom Filler Words"))
        } footer: {
            note("Enter one word or phrase per line. Saving an empty custom list removes no filler words.")
        }
    }

    private func context(_ settings: ExtendedSettings) -> some View {
        RoseSectionCard {
            toggle("Include App and Window Context", settings.contextAwarePostProcessing,
                   patch: DictationSettingsState.contextPatch)
            toggle("Include Recent Dictation History",
                   settings.contextAwarePostProcessing && settings.includeRecentHistoryContext) {
                ["include_recent_history_context": .bool($0)]
            }
            .disabled(!settings.contextAwarePostProcessing)
        } header: {
            Text(t("Post-Processing Context"))
        } footer: {
            note("Compatible prompts can send the active app name and window title to the post-processing provider. Recent history separately allows excerpts from up to two recent dictations.")
        }
    }

    private func editPrompt(_ settings: ExtendedSettings) -> some View {
        RoseSectionCard {
            editor("Edit Mode Prompt", draft(\.editPrompt, fallback: settings.editModePrompt), height: 112)
            HStack {
                Button(t("Save")) {
                    guard let value = state.editPrompt else { return }
                    Task {
                        if await state.save(["edit_mode_prompt": .string(value)], client: client) {
                            state.editPrompt = nil
                        }
                    }
                }
                .disabled(state.editPrompt == nil || state.editPrompt == settings.editModePrompt ||
                    state.editPrompt?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty == true)
                Button(t("Use Default")) {
                    Task {
                        if await state.save(["edit_mode_prompt": .null], client: client) { state.editPrompt = nil }
                    }
                }
                .disabled(state.editPrompt == nil && settings.editModePrompt == ExtendedSettings.defaultEditModePrompt)
            }
        } header: {
            Text(t("Edit Mode Prompt"))
        } footer: {
            note("Edit Mode sends these instructions along with the selected text and your spoken edit request.")
        }
    }

    private func http(_ settings: ExtendedSettings) -> some View {
        let saved = HTTPSTTDraft(settings)
        let value = state.http?.draft ?? saved
        return RoseSectionCard {
            note(Self.pauseUploadDisclosure)
            httpFields(settings, saved: saved, value: value)
                .disabled(state.httpConflict)
            if value.enabled, let destination = value.destination?.string {
                VStack(alignment: .leading, spacing: 4) {
                    note("Handy will upload recorded audio for batch transcription to this destination.")
                    note("With HTTP transcription enabled, Handy uploads meeting audio and imported files, including watched folders.")
                    Text(verbatim: destination)
                        .font(.caption.monospaced())
                        .textSelection(.enabled)
                }
            }
            if settings.sttHttpEnabled {
                note("HTTP transcription is currently enabled.")
            }
            if state.httpConflict {
                Text(t("The HTTP endpoint or enabled setting changed elsewhere. Discard these edits and review the current settings before making changes."))
                    .font(.caption)
                    .foregroundStyle(RoseGlass.amber)
            }
            HStack {
                Button(t("Save HTTP Settings")) { Task { await state.saveHTTP(client: client) } }
                    .disabled(state.http == nil || state.httpConflict)
                Button(t("Discard Changes")) {
                    let refresh = state.httpConflict
                    state.discardHTTP()
                    if refresh { Task { await state.refresh(client: client) } }
                }
                .disabled(state.http == nil)
            }
        } header: {
            Text(t("OpenAI-Compatible HTTP Transcription"))
        } footer: {
            note("HTTP transcription uses batch requests without live preview. The optional API key is stored in local settings, outside Keychain.")
        }
        .alert(t("Save Unencrypted HTTP Endpoint?"), isPresented: Binding(
            get: { state.unencryptedHTTPDestination != nil },
            set: { if !$0 { state.unencryptedHTTPDestination = nil } }
        ), presenting: state.unencryptedHTTPDestination) { destination in
            Button(t("Save Anyway")) {
                Task { await state.saveHTTP(client: client, confirmedDestination: destination) }
            }
            Button(t("Cancel"), role: .cancel) {}
        } message: { destination in
            Text(verbatim: t("Audio sent to this destination over HTTP is unencrypted.") + "\n\n" + destination)
        }
    }

    @ViewBuilder
    private func httpFields(_ settings: ExtendedSettings, saved: HTTPSTTDraft, value: HTTPSTTDraft) -> some View {
        RoseToggleRow(title: t("Use HTTP Transcription"), isOn: httpBinding(\.enabled, saved: saved))
        RoseSettingRow(title: t("Endpoint")) {
            TextField(t("Endpoint"), text: httpBinding(\.endpoint, saved: saved))
                .modifier(RoseTextFieldStyle())
                .frame(maxWidth: 240)
        }
        RoseSettingRow(title: t("Model (optional)")) {
            TextField(t("Model (optional)"), text: httpBinding(\.model, saved: saved))
                .modifier(RoseTextFieldStyle())
                .frame(maxWidth: 240)
        }
        RoseSettingRow(title: t("API Key")) {
            SecureField(t("Enter a new key"), text: Binding(
                get: {
                    if case .replace(let key)? = state.http?.draft.credential { return key }
                    return ""
                },
                set: { key in
                    state.updateHTTP { $0.credential = key.isEmpty ? .retain : .replace(key) }
                }
            ))
            .modifier(RoseTextFieldStyle())
            .frame(maxWidth: 240)
        }
        if settings.hasSttHttpApiKey || value.credential != .retain {
            HStack {
                if value.credential == .clear {
                    note("The saved API key will be cleared when you save.")
                    Button(t("Cancel Key Change")) { state.updateHTTP { $0.credential = .retain } }
                } else {
                    if settings.hasSttHttpApiKey, value.credential == .retain {
                        note(value.retainsKey(from: settings) ? "The saved API key will be kept." :
                            "Changing the origin clears the saved API key.")
                    }
                    Button(t("Clear")) { state.updateHTTP { $0.credential = .clear } }
                }
            }
        }
    }

    private func httpBinding<Value>(_ key: WritableKeyPath<HTTPSTTDraft, Value>,
                                    saved: HTTPSTTDraft) -> Binding<Value> {
        Binding(get: { (state.http?.draft ?? saved)[keyPath: key] }, set: { value in
            state.updateHTTP { $0[keyPath: key] = value }
        })
    }

    private func draft(_ key: ReferenceWritableKeyPath<DictationSettingsState, String?>,
                       fallback: String) -> Binding<String> {
        Binding(get: { state[keyPath: key] ?? fallback }, set: {
            state[keyPath: key] = $0 == fallback ? nil : $0
        })
    }

    private func toggle(_ title: String, _ value: Bool, patch: @escaping (Bool) -> [String: JSONValue]) -> some View {
        RoseToggleRow(title: t(title), isOn: Binding(get: { value }, set: { enabled in
            Task { await state.save(patch(enabled), client: client) }
        }))
    }

    private func numberRow(_ title: String, draft: Binding<String>, range: ClosedRange<Int>,
                           save: @escaping (Int) async -> Void) -> some View {
        let value = Int(draft.wrappedValue.trimmingCharacters(in: .whitespacesAndNewlines))
        return RoseSettingRow(title: t(title)) {
            HStack {
                TextField(t(title), text: draft, prompt: Text("\(range.lowerBound)–\(range.upperBound)"))
                    .modifier(RoseTextFieldStyle())
                    .frame(width: 76)
                    .monospacedDigit()
                Button(t("Apply")) {
                    if let value { Task { await save(value) } }
                }
                .disabled(value.map { !range.contains($0) } ?? true)
            }
        }
    }

    private func editor(_ title: String, _ value: Binding<String>, height: CGFloat) -> some View {
        TextEditor(text: value)
            .font(.callout)
            .frame(height: height)
            .scrollContentBackground(.hidden)
            .modifier(RoseTextFieldStyle())
            .accessibilityLabel(t(title))
    }

    private func note(_ key: String) -> some View {
        Text(t(key)).font(.caption).foregroundStyle(.secondary)
    }
}
