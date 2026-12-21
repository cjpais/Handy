import SwiftUI

enum LanguageCatalog {
    static let auto = "auto"

    static let commonCodes: [String] = [
        "auto", "en", "ru", "de", "fr", "es", "it", "pt", "nl", "pl", "uk",
        "tr", "ja", "ko", "zh", "ar", "hi", "he", "sv", "no", "da", "fi",
        "cs", "el", "ro", "hu", "bg", "sr", "hr", "sk", "sl", "lt", "lv",
        "et", "vi", "th", "id", "ms", "ca", "fa", "ur", "bn", "ta", "te",
        "mr", "gu", "kn", "ml", "pa", "sw", "af", "sq", "hy", "az", "eu",
        "be", "bs", "gl", "is", "kk", "ky", "mk", "mn", "ne", "si", "tl",
        "uz", "cy", "ga", "mt", "la", "eo",
    ]

    static func options(including current: String?) -> [String] {
        var codes = commonCodes
        if let current, !current.isEmpty, !codes.contains(current) {
            codes.append(current)
        }
        return codes
    }

    static func displayName(for code: String, language: AppLanguage = .en) -> String {
        if code == auto { return L10n(language: language)("Auto-detect") }
        if let name = L10n(language: language).locale.localizedString(forLanguageCode: code), !name.isEmpty {
            return name.prefix(1).uppercased() + name.dropFirst()
        }
        return code.uppercased()
    }
}

private struct InputLevelMeter: View {
    let hud: HudState
    @Environment(\.strings) private var t
    @Environment(\.roseSuspended) private var suspended

    var body: some View {
        RoseWaveformMeter(level: suspended ? 0 : hud.micRMS, title: t("Input Level"))
    }
}

struct GeneralSettingsView: View {
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @ViewState private var soundTestCount = 0
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

    var body: some View {
        RoseSettingsPage {
            RoseSectionCard(t("Interface")) {
                RoseSettingRow(title: t("App Language")) {
                    RoseSegmentedPill(title: t("App Language"), selection: appLanguageBinding,
                                      options: ["auto", "en", "ru"]) {
                        ["auto": t("Auto"), "en": "English", "ru": "Русский"][$0] ?? $0
                    }
                }
                RoseSettingRow(title: t("Appearance")) {
                    RoseSegmentedPill(title: t("Appearance"), selection: themeBinding,
                                      options: ["system", "light", "dark"]) {
                        ["system": t("System"), "light": t("Light"), "dark": t("Dark")][$0] ?? $0
                    }
                }
            }
            shortcutsSection
            audioSection
            languageAndBehaviorSection
            hudAndOverlaySection
        }

        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .sheet(isPresented: shortcutSheetBinding) {
            ShortcutRecorderSheet(model: model, client: client)
        }
    }

    private var appLanguageBinding: Binding<String> {
        Binding(get: {
            let raw = model.settings?.appLanguage?.lowercased() ?? ""
            return raw.isEmpty || raw == "auto" ? "auto" : AppLanguage.resolve(raw).rawValue
        }, set: { value in
            Task { await model.updateSettings(SettingsPatch(["app_language": .string(value)]), client: client) }
        })
    }

    private var themeBinding: Binding<String> {
        Binding(get: { model.appearance.theme }, set: { value in
            Task { await model.updateSettings(SettingsPatch(["theme": .string(value)]), client: client) }
        })
    }

    // MARK: - Shortcuts

    private var shortcutsSection: some View {
        RoseSectionCard {
            if model.shortcutBindings.isEmpty {
                Text(t("Shortcuts appear once Handy connects."))
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                ForEach(model.shortcutBindings) { binding in
                    ShortcutBindingRow(binding: binding, model: model, client: client)
                }
            }
        } header: {
            Text(t("Shortcuts"))
        } footer: {
            Text(t("Global shortcuts are suspended while you record a new key combination."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private var shortcutSheetBinding: Binding<Bool> {
        Binding(
            get: { model.recordingShortcut != nil },
            set: { presented in
                if !presented {
                    Task { await model.cancelShortcutRecording(client: client) }
                }
            }
        )
    }

    // MARK: - Audio

    private var audioSection: some View {
        RoseSectionCard {
            RoseMenuPickerRow(t("Microphone"), selection: microphoneBinding) {
                ForEach(microphoneOptions, id: \.selection) { device in
                    Text(device.selection == .systemDefault ? t("Default") : device.name).tag(device.selection)
                }
            }

            RoseSettingRow(title: t("Input Level")) {
                InputLevelMeter(hud: model.hud)
            }

            RoseMenuPickerRow(t("Output Device"), selection: outputDeviceBinding) {
                ForEach(outputDeviceOptions, id: \.selection) { device in
                    Text(device.selection == .systemDefault ? t("Default") : device.name).tag(device.selection)
                }
            }

            RoseMenuPickerRow(t("Clamshell Microphone"), selection: clamshellMicrophoneBinding) {
                ForEach(clamshellMicrophoneOptions, id: \.selection) { device in
                    Text(device.selection == .systemDefault ? t("Default") : device.name).tag(device.selection)
                }
            }

            toggleRow(
                t("Always-On Microphone"),
                key: "always_on_microphone",
                value: model.settings?.alwaysOnMicrophone ?? false
            )
            toggleRow(
                t("Mute While Recording"),
                key: "mute_while_recording",
                value: model.settings?.muteWhileRecording ?? false
            )

            RoseToggleRow(
                title: t("Audio Feedback"),
                isOn: toggleBinding(key: "audio_feedback", value: model.settings?.audioFeedback ?? false)
            ) {
                Button {
                    if motion.enabled { soundTestCount += 1 }
                    Task { await model.playTestSound(client: client) }
                } label: {
                    Label {
                        Text(t("Test Sound"))
                    } icon: {
                        Image(systemName: "speaker.wave.3.fill")
                            .symbolEffect(.variableColor, value: soundTestCount)
                    }
                }
                .controlSize(.small)
            }
        } header: {
            Text(t("Audio"))
        } footer: {
            Text(t("Clamshell microphone is used when the lid is closed."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private var microphoneOptions: [AudioDeviceInfo] {
        Self.deviceOptions(
            model.audioDevices?.microphones,
            selected: model.settings?.selectedMicrophone,
            defaultLabel: t("Default")
        )
    }

    private var clamshellMicrophoneOptions: [AudioDeviceInfo] {
        Self.deviceOptions(
            model.audioDevices?.microphones,
            selected: model.settings?.clamshellMicrophone,
            defaultLabel: t("Default")
        )
    }

    private var outputDeviceOptions: [AudioDeviceInfo] {
        Self.deviceOptions(
            model.audioDevices?.outputDevices,
            selected: model.settings?.selectedOutputDevice,
            defaultLabel: t("Default")
        )
    }

    static func deviceOptions(
        _ devices: [AudioDeviceInfo]?,
        selected: String?,
        defaultLabel: String = "Default"
    ) -> [AudioDeviceInfo] {
        var options: [AudioDeviceInfo] = [
            AudioDeviceInfo(index: "default", name: defaultLabel, isDefault: true)
        ]
        var seen: Set<AudioDeviceSelection> = [.systemDefault]
        for device in devices ?? [] {
            let selection = device.selection
            guard seen.insert(selection).inserted else { continue }
            options.append(device)
        }
        let resolved = AudioDeviceSelection.resolve(selected, in: devices)
        if case .named(let name) = resolved, !seen.contains(resolved) {
            options.append(AudioDeviceInfo(index: name, name: name, isDefault: false))
        }
        return options
    }

    private var microphoneBinding: Binding<AudioDeviceSelection> {
        Binding(
            get: { AudioDeviceSelection.resolve(model.settings?.selectedMicrophone, in: model.audioDevices?.microphones) },
            set: { selection in
                Task { await updateDevice("selected_microphone", selection: selection) }
            }
        )
    }

    private var outputDeviceBinding: Binding<AudioDeviceSelection> {
        Binding(
            get: { AudioDeviceSelection.resolve(model.settings?.selectedOutputDevice, in: model.audioDevices?.outputDevices) },
            set: { selection in
                Task { await updateDevice("selected_output_device", selection: selection) }
            }
        )
    }

    private var clamshellMicrophoneBinding: Binding<AudioDeviceSelection> {
        Binding(
            get: { AudioDeviceSelection.resolve(model.settings?.clamshellMicrophone, in: model.audioDevices?.microphones) },
            set: { selection in
                Task { await updateDevice("clamshell_microphone", selection: selection) }
            }
        )
    }

    private func updateDevice(_ key: String, selection: AudioDeviceSelection) async {
        await model.updateSettings(SettingsPatch([key: selection.patchValue]), client: client)
    }

    // MARK: - Language & Behavior

    private var languageAndBehaviorSection: some View {
        RoseSectionCard {
            RoseMenuPickerRow(t("Language"), selection: languageBinding) {
                ForEach(LanguageCatalog.options(including: model.settings?.selectedLanguage), id: \.self) { code in
                    Text(LanguageCatalog.displayName(for: code, language: t.language)).tag(code)
                }
            }

            toggleRow(
                t("Translate to English"),
                key: "translate_to_english",
                value: model.settings?.translateToEnglish ?? false
            )
            RoseMenuPickerRow(t("Shortcut Activation"), selection: shortcutActivationBinding) {
                Text(t("Hold or Toggle")).tag("hold_or_toggle")
                Text(t("Push-to-Talk")).tag("push_to_talk")
                Text(t("Toggle")).tag("toggle")
            }
            toggleRow(
                t("Auto-Submit"),
                key: "auto_submit",
                value: model.settings?.autoSubmit ?? false
            )
            toggleRow(
                t("Show in Menu Bar"),
                key: "show_tray_icon",
                value: model.settings?.showTrayIcon ?? true
            )
            toggleRow(
                t("Start Hidden"),
                key: "start_hidden",
                value: model.settings?.startHidden ?? false
            )
            toggleRow(
                t("Launch at Login"),
                key: "autostart_enabled",
                value: model.settings?.autostartEnabled ?? false
            )
        } header: {
            Text(t("Language & Behavior"))
        } footer: {
            Text(t("Hold or Toggle records while the shortcut is held, or locks recording after a tap."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private var languageBinding: Binding<String> {
        Binding(
            get: { model.settings?.selectedLanguage ?? LanguageCatalog.auto },
            set: { code in
                Task {
                    await model.updateSettings(
                        SettingsPatch(["selected_language": .string(code)]),
                        client: client
                    )
                }
            }
        )
    }

    private var shortcutActivationBinding: Binding<String> {
        Binding(
            get: { model.settings?.shortcutActivation ?? "hold_or_toggle" },
            set: { value in
                Task {
                    await model.updateSettings(
                        SettingsPatch(["shortcut_activation": .string(value)]),
                        client: client
                    )
                }
            }
        )
    }

    // MARK: - HUD & Overlay

    private var hudAndOverlaySection: some View {
        RoseSectionCard {
            RoseMenuPickerRow(t("Overlay Style"), selection: overlayStyleBinding) {
                Text(t("Live")).tag("live")
                Text(t("Compact")).tag("minimal")
                Text(t("None")).tag("none")
            }

            RoseMenuPickerRow(t("Overlay Position"), selection: overlayPositionBinding) {
                Text(t("Top")).tag("top")
                Text(t("Bottom")).tag("bottom")
            }
        } header: {
            Text(t("HUD & Overlay"))
        } footer: {
            Text(t("The overlay sits under the menu bar or at the bottom of the screen on external displays."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private var overlayStyleBinding: Binding<String> {
        Binding(
            get: {
                let style = model.settings?.overlayStyle
                return ["live", "minimal", "none"].contains(style ?? "") ? (style ?? "live") : "live"
            },
            set: { value in
                Task {
                    await model.updateSettings(
                        SettingsPatch(["overlay_style": .string(value)]),
                        client: client
                    )
                }
            }
        )
    }

    private var overlayPositionBinding: Binding<String> {
        Binding(
            get: { model.settings?.overlayPosition == "bottom" ? "bottom" : "top" },
            set: { value in
                Task {
                    await model.updateSettings(
                        SettingsPatch(["overlay_position": .string(value)]),
                        client: client
                    )
                }
            }
        )
    }

    // MARK: - Shared rows

    private func toggleRow(_ title: String, key: String, value: Bool) -> some View {
        RoseToggleRow(title: title, isOn: toggleBinding(key: key, value: value))
    }

    private func toggleBinding(key: String, value: Bool) -> Binding<Bool> {
        Binding(
            get: { value },
            set: { newValue in
                Task {
                    await model.updateSettings(
                        SettingsPatch([key: .bool(newValue)]),
                        client: client
                    )
                }
            }
        )
    }
}

private struct ShortcutBindingRow: View {
    @Environment(\.strings) private var t
    let binding: ShortcutBindingInfo
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

    var body: some View {
        HStack(spacing: 12) {
            VStack(alignment: .leading, spacing: 2) {
                Text(t(binding.name))
                    .font(.body.weight(.medium))
                if !binding.description.isEmpty {
                    Text(t(binding.description))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 8)
            KeycapBadge(binding: binding.currentBinding)
            Button(t("Record")) {
                model.presentShortcutRecorder(for: binding)
            }
            .controlSize(.small)
            Button(t("Reset")) {
                Task { await model.resetShortcut(id: binding.id, client: client) }
            }
            .controlSize(.small)
            .disabled(binding.currentBinding == binding.defaultBinding)
        }
        .padding(.vertical, 2)
    }
}

struct ShortcutRecorderSheet: View {
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

    var body: some View {
        VStack(spacing: 14) {
            Image(systemName: "keyboard")
                .font(.system(size: 28, weight: .regular))
                .foregroundStyle(model.isCapturingShortcut ? RoseGlass.deepRose : Color.secondary)
                .symbolEffect(.pulse, isActive: model.isCapturingShortcut && motion.enabled)
            Text(t("Record Shortcut"))
                .font(.headline)
            if let binding = model.recordingShortcut {
                Text(t(binding.name))
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }
            Text(model.needsShortcutModifier
                 ? t("Add a modifier key")
                 : ShortcutKeyFormatter.captureLabel(model.shortcutCapturePreview, language: t.language))
                .font(.title3.monospaced())
                .frame(minWidth: 220, minHeight: 44)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(Color.primary.opacity(0.06))
                )
                .overlay {
                    RoundedRectangle(cornerRadius: 8)
                        .strokeBorder(RoseGlass.rose.opacity(model.isCapturingShortcut ? 0.42 : 0))
                }
                .background {
                    if model.isCapturingShortcut && motion.enabled {
                        TimelineView(.animation(minimumInterval: 1.0 / 24)) { timeline in
                            let pulse = (1 + sin(timeline.date.timeIntervalSinceReferenceDate * 3)) / 2
                            RoundedRectangle(cornerRadius: 8)
                                .strokeBorder(RoseGlass.rose.opacity(0.12 + pulse * 0.16), lineWidth: 2)
                                .padding(-3 - pulse * 2)
                        }
                        .accessibilityHidden(true)
                    }
                }
            if let error = model.shortcutCaptureError, !error.isEmpty {
                Text(t(error))
                    .font(.caption)
                    .foregroundStyle(RoseGlass.amber)
                    .multilineTextAlignment(.center)
            }
            Text(t("Press Escape to cancel. Existing shortcuts are suspended while recording."))
                .font(.caption)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
            HStack {
                Spacer()
                Button(t("Cancel")) {
                    Task { await model.cancelShortcutRecording(client: client) }
                }
                .keyboardShortcut(.cancelAction)
            }
        }
        .buttonStyle(RosePillButtonStyle())
        .padding(24)
        .frame(width: 360)
        .task { await model.beginShortcutCapture(client: client) }
        .onDisappear {
            Task { await model.cancelShortcutRecording(client: client) }
        }
    }
}
