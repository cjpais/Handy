import SwiftUI

struct MenuBarControls: View {
    let menu: MenuBarModel
    let client: ControlApiClient
    @Environment(\.strings) private var t
    @Environment(\.rosePalette) private var palette

    private var busy: Bool { menu.pending != nil || menu.window.isUnloadingModel }
    private var recording: Bool { menu.window.hud.statusIsRecording || menu.window.hud.snapshot.voiceActive }
    private var loadStatus: ModelLoadStatus? { menu.window.modelLoadStatus ?? menu.status?.modelLoadStatus }

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 10)
        VStack(spacing: 4) {
            HStack(spacing: 6) {
                Text(t("Model"))
                    .fixedSize(horizontal: true, vertical: false)
                modelState
                Spacer(minLength: 0)
                modelMenu
            }
            .disabled(busy || recording)
            Rectangle().fill(palette.hairline).frame(height: 1)
            HStack(spacing: 6) {
                Text(t("Microphone"))
                    .fixedSize(horizontal: true, vertical: false)
                if menu.pending == .microphone { ProgressView().controlSize(.mini) }
                Spacer(minLength: 0)
                microphoneMenu
            }
            .disabled(busy || recording)
            Rectangle().fill(palette.hairline).frame(height: 1)
            HStack(spacing: 6) {
                Text(t("Language"))
                    .fixedSize(horizontal: true, vertical: false)
                if menu.pending == .language { ProgressView().controlSize(.mini) }
                Spacer(minLength: 0)
                languageMenu
            }
            .disabled(busy || recording)
            Rectangle().fill(palette.hairline).frame(height: 1)
            HStack(spacing: 6) {
                Text(t("Translate to English"))
                    .fixedSize(horizontal: true, vertical: false)
                Spacer(minLength: 0)
                if menu.pending == .translation { ProgressView().controlSize(.mini) }
                Toggle(t("Translate to English"), isOn: Binding(get: { menu.translationEnabled }, set: { enabled in
                    Task { await menu.setTranslationEnabled(enabled, client: client) }
                }))
                .toggleStyle(RoseSwitchStyle(showsLabel: false))
                .disabled(busy)
            }
            .frame(minHeight: 24)
            .help(t(menu.nativeEditorEnabled
                ? "Toggle English translation in the native editor. When off, dictation stays in its original language."
                : "Translate spoken audio into English when supported by the active model."))
            Rectangle().fill(palette.hairline).frame(height: 1)
            HStack(spacing: 6) {
                Text(t("Post-Processing"))
                    .fixedSize(horizontal: true, vertical: false)
                if menu.paused {
                    Text(t("Paused")).foregroundStyle(RoseGlass.amber)
                }
                Spacer(minLength: 0)
                if menu.pending == .processing {
                    ProgressView().controlSize(.mini)
                } else if menu.paused || menu.automaticProcessingEnabled {
                    Button(t(menu.paused ? "Resume" : "Pause"), systemImage: menu.paused ? "play.fill" : "pause.fill") {
                        Task { await menu.togglePause(client: client) }
                    }
                    .labelStyle(.iconOnly)
                    .buttonStyle(MenuBarHoverButtonStyle())
                    .help(t(menu.paused ? "Resume automatic post-processing" : "Pause until resumed or Handy quits"))
                    .disabled(busy || (menu.fetchesEnabled && menu.status?.postProcessPaused == nil))
                }
                Toggle(t("Post-Processing"), isOn: Binding(get: { menu.postProcessEnabled }, set: { enabled in
                    Task { await menu.setProcessingEnabled(enabled, client: client) }
                }))
                .toggleStyle(RoseSwitchStyle(showsLabel: false))
                .disabled(busy)
            }
            .frame(minHeight: 24)
        }
        .padding(.horizontal, 9)
        .padding(.vertical, 5)
        .background {
            shape.fill(palette.cardFill)
            shape.strokeBorder(palette.cardBorder)
        }
        .controlSize(.small)
        .font(.caption)
        .lineLimit(1)
        .foregroundStyle(.secondary)
        .disabled(!menu.window.hud.connected)
    }

    @ViewBuilder private var modelState: some View {
        if case .load = menu.pending {
            ProgressView().controlSize(.mini)
            Text(t("Loading…"))
        } else if menu.pending == .unload || menu.window.isUnloadingModel {
            ProgressView().controlSize(.mini)
            Text(t("Unloading…"))
        } else if loadStatus?.isLoaded == true {
            Button {
                Task {
                    await menu.perform(.unload) {
                        await menu.window.unloadModel(client: client)
                        menu.lastError = menu.window.lastError
                    }
                }
            } label: {
                Label(t("Loaded"), systemImage: "eject.fill").foregroundStyle(RoseGlass.moss)
            }
            .buttonStyle(MenuBarHoverButtonStyle())
            .accessibilityLabel(t("Unload Model"))
            .help(t("Unload the active model from memory"))
        } else if loadStatus != nil {
            Text(t("Unloaded"))
        } else if menu.refreshing {
            ProgressView().controlSize(.mini).accessibilityLabel(t("Loading…"))
        }
    }

    private var modelMenu: some View {
        let id: String
        if case .load(let loadingID) = menu.pending { id = loadingID } else { id = menu.selectedModelId }
        let selected = menu.models.first { $0.id == id }
        let name = selected?.name ?? (menu.selectedModelId.isEmpty ? t("No Model Selected") : menu.selectedModelId)
        return Menu {
            Picker(t("Model"), selection: Binding(get: { menu.selectedModelId }, set: selectModel)) {
                if selected?.isDownloaded != true { Text(name).tag(menu.selectedModelId) }
                ForEach(menu.models.filter(\.isDownloaded)) { model in Text(model.name).tag(model.id) }
            }
            if let selected, selected.isDownloaded, loadStatus?.isLoaded == false {
                Divider()
                Button(t("Load Model")) { selectModel(selected.id) }
            }
        } label: {
            menuLabel(name)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .accessibilityLabel(t("Model"))
        .accessibilityValue(name)
        .help(name)
    }

    private func selectModel(_ id: String) {
        guard let model = menu.models.first(where: { $0.id == id }) else { return }
        Task {
            await menu.perform(.load(id)) {
                if !(await menu.window.selectModel(model, client: client)) {
                    menu.lastError = menu.window.lastError
                } else if menu.window.modelLoadStatus?.isLoaded == false {
                    menu.lastError = "Model will load on the next dictation"
                }
            }
        }
    }

    private var microphoneMenu: some View {
        let selected = menu.selectedMicrophone
        var seen: Set<AudioDeviceSelection> = [.systemDefault]
        let choices = menu.microphones.filter { mic in
            let selection = mic.selection
            return selection != .systemDefault && seen.insert(selection).inserted
        }
        let device = choices.first { $0.selection == selected }
        let name: String = switch selected {
        case .systemDefault: t("Default")
        case .named(let deviceName): device?.name ?? deviceName
        }
        return Menu {
            Picker(t("Microphone"), selection: Binding(get: { menu.selectedMicrophone }, set: { selection in
                Task { await menu.changeMicrophone(selection, client: client) }
            })) {
                Text(t("Default")).tag(AudioDeviceSelection.systemDefault)
                ForEach(choices, id: \.selection) { mic in
                    Text(mic.name).tag(mic.selection)
                }
                if case .named = selected, device == nil { Text(name).tag(selected).disabled(true) }
            }
        } label: {
            menuLabel(name)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .accessibilityLabel(t("Microphone"))
        .accessibilityValue(name)
        .help(name)
    }

    private var languageMenu: some View {
        let code = menu.selectedLanguage
        let name = LanguageCatalog.displayName(for: code, language: t.language)
        return Menu {
            Picker(t("Language"), selection: Binding(get: { menu.selectedLanguage }, set: { next in
                Task { await menu.setLanguage(next, client: client) }
            })) {
                ForEach(LanguageCatalog.options(including: code), id: \.self) { option in
                    Text(LanguageCatalog.displayName(for: option, language: t.language)).tag(option)
                }
            }
        } label: {
            menuLabel(name)
        }
        .menuStyle(.borderlessButton)
        .fixedSize()
        .accessibilityLabel(t("Language"))
        .accessibilityValue(name)
        .help(name)
    }

    private func menuLabel(_ name: String) -> some View {
        Text(name)
            .font(.caption.weight(.semibold))
            .foregroundStyle(palette.label)
            .truncationMode(.middle)
            .frame(maxWidth: 138, alignment: .trailing)
    }
}
