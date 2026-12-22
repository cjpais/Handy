import SwiftUI

struct VoiceSettingsView: View {
    @Environment(\.strings) private var t
    @Bindable var model: VoiceModeModel
    let client: ControlApiClient

    var body: some View {
        RoseSettingsPage {
            RoseSectionCard(t("Conversation")) {
                RoseMenuPickerRow(t("Mode"), selection: conversationModeBinding) {
                    Text(t("Brainstorm")).tag("brainstorm")
                    Text(t("Pair Programming")).tag("pair_programming")
                    Text(t("Background Companion")).tag("background_companion")
                }
                .disabled(model.uiState.active)
                RoseMenuPickerRow(t("AEC"), selection: aecModeBinding) {
                    Text("WebRTC AEC3").tag("web_rtc_aec3")
                    Text(t("Bypass")).tag("bypass")
                }
                .disabled(model.uiState.active)
                RoseSettingRow(title: t("T3 Thread ID")) {
                    TextField(t("T3 Thread ID"), text: t3ThreadBinding, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                        .disabled(model.uiState.active)
                        .onSubmit {
                            Task { await persistT3Thread() }
                        }
                }
            }

            RoseSectionCard("Hermes") {
                RoseMenuPickerRow(t("Hermes Mode"), selection: hermesModeBinding) {
                    Text(t("Hybrid")).tag("hybrid")
                    Text(t("Direct")).tag("direct")
                    Text(t("Off")).tag("off")
                }
                .disabled(model.uiState.active)
                RoseSettingRow(title: t("Gateway URL")) {
                    TextField(t("Gateway URL"), text: hermesUrlBinding, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                        .disabled(model.uiState.active)
                        .onSubmit {
                            Task { await persistHermesUrl() }
                        }
                }
                HStack {
                    Button(model.testingHermes ? t("Testing…") : t("Test Hermes")) {
                        Task { await model.testHermes(client: client) }
                    }
                    .disabled(model.testingHermes)
                    if let health = model.hermesHealth {
                        Text(health.ok ? (health.version.map { "OK · \($0)" } ?? "OK") : (health.error ?? t("Unreachable")))
                            .font(.caption)
                            .foregroundStyle(health.ok ? Color.secondary : RoseGlass.amber)
                    }
                }
            }

            RoseSectionCard(t("Piper TTS")) {
                sliderRow(t("Volume"), readout: model.ttsVolume.formatted(.percent.locale(t.locale))) {
                    Slider(value: ttsVolumeBinding, in: 0...1) { editing in
                        if !editing {
                            Task { await commitTtsVolume() }
                        }
                    }
                }
                sliderRow(t("Speed"), readout: model.ttsSpeed.formatted(.number.precision(.fractionLength(2)).locale(t.locale)) + "×") {
                    Slider(value: ttsSpeedBinding, in: 0.5...2) { editing in
                        if !editing {
                            Task { await commitTtsSpeed() }
                        }
                    }
                }
                Text(model.uiState.piperAvailable ? t("Piper is available.") : t("Piper is not available."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            RoseSectionCard(t("Silence Thresholds")) {
                sliderRow(t("Fast silence (ms)"), readout: Int(model.fastSilenceMs).formatted(.number.locale(t.locale))) {
                    Slider(value: fastSilenceBinding, in: 350...1500, step: 50) { editing in
                        if !editing {
                            Task { await commitFastSilence() }
                        }
                    }
                }
                sliderRow(t("Incomplete silence (ms)"), readout: Int(model.incompleteSilenceMs).formatted(.number.locale(t.locale))) {
                    Slider(value: incompleteSilenceBinding, in: 1200...4000, step: 50) { editing in
                        if !editing {
                            Task { await commitIncompleteSilence() }
                        }
                    }
                }
            }

            RoseSectionCard(t("Archived Sessions")) {
                if model.sessions.isEmpty {
                    Text(t("No archived sessions yet."))
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(model.sessions) { session in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(session.title)
                            Text(t.mode(session.mode) + " · " + t("Turns") + ": \(session.turnCount) · " + t("Diagrams") + ": \(session.diagramCount)")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
            }
        }
    }

    private var conversationModeBinding: Binding<String> {
        Binding(
            get: { model.conversationMode },
            set: { value in
                model.conversationMode = value
                Task {
                    await model.patchSettings(SettingsPatch(["voice_mode_kind": .string(value)]), client: client)
                }
            }
        )
    }

    private var aecModeBinding: Binding<String> {
        Binding(
            get: { model.aecMode },
            set: { value in
                model.aecMode = value
                Task {
                    await model.patchSettings(SettingsPatch(["voice_aec_mode": .string(value)]), client: client)
                }
            }
        )
    }

    private var hermesModeBinding: Binding<String> {
        Binding(
            get: { model.hermesMode },
            set: { value in
                model.hermesMode = value
                Task {
                    await model.patchSettings(SettingsPatch(["voice_hermes_mode": .string(value)]), client: client)
                }
            }
        )
    }

    private var hermesUrlBinding: Binding<String> {
        Binding(
            get: { model.hermesUrl },
            set: { model.hermesUrl = $0 }
        )
    }

    private var t3ThreadBinding: Binding<String> {
        Binding(
            get: { model.t3ThreadId },
            set: { model.t3ThreadId = $0 }
        )
    }

    private func sliderRow<Control: View>(
        _ title: String, readout: String, @ViewBuilder slider: () -> Control
    ) -> some View {
        let control = slider()
        return RoseSettingRow(title: title) {
            HStack(spacing: 8) {
                control
                    .controlSize(.small)
                    .frame(maxWidth: 200)
                    .accessibilityLabel(title)
                Text(readout)
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
                    .frame(width: 46)
                    .padding(.vertical, 3)
                    .background(Color.primary.opacity(0.07), in: Capsule())
                    .accessibilityHidden(true)
            }
        }
    }

    private var ttsVolumeBinding: Binding<Double> {
        Binding(
            get: { model.ttsVolume },
            set: { model.ttsVolume = $0 }
        )
    }

    private var ttsSpeedBinding: Binding<Double> {
        Binding(
            get: { model.ttsSpeed },
            set: { model.ttsSpeed = $0 }
        )
    }

    private var fastSilenceBinding: Binding<Double> {
        Binding(
            get: { model.fastSilenceMs },
            set: { model.fastSilenceMs = $0 }
        )
    }

    private var incompleteSilenceBinding: Binding<Double> {
        Binding(
            get: { model.incompleteSilenceMs },
            set: { model.incompleteSilenceMs = $0 }
        )
    }

    private func commitTtsVolume() async {
        await model.patchSettings(
            SettingsPatch(["voice_tts_volume": .double(model.ttsVolume)]),
            client: client,
            reloadSessions: false
        )
    }

    private func commitTtsSpeed() async {
        await model.patchSettings(
            SettingsPatch(["voice_tts_length_scale": .double(model.ttsSpeed)]),
            client: client,
            reloadSessions: false
        )
    }

    private func commitFastSilence() async {
        await model.patchSettings(
            SettingsPatch(["voice_fast_silence_ms": .int(Int(model.fastSilenceMs))]),
            client: client,
            reloadSessions: false
        )
    }

    private func commitIncompleteSilence() async {
        await model.patchSettings(
            SettingsPatch(["voice_incomplete_silence_ms": .int(Int(model.incompleteSilenceMs))]),
            client: client,
            reloadSessions: false
        )
    }

    private func persistHermesUrl() async {
        let trimmed = model.hermesUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        let value: SettingsPatchValue = trimmed.isEmpty ? .null : .string(trimmed)
        await model.patchSettings(SettingsPatch(["voice_hermes_url": value]), client: client)
    }

    private func persistT3Thread() async {
        let trimmed = model.t3ThreadId.trimmingCharacters(in: .whitespacesAndNewlines)
        let value: SettingsPatchValue = trimmed.isEmpty ? .null : .string(trimmed)
        await model.patchSettings(SettingsPatch(["voice_t3_thread_id": value]), client: client)
    }
}
