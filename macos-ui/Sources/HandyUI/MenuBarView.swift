import AppKit
import SwiftUI

@MainActor
@Observable
final class MenuBarModel {
    let window: MainWindowModel
    var appearance: AppAppearance { window.appearance }
    var settings: SettingsPayload? { window.settings }

    init(window: MainWindowModel) {
        self.window = window
    }

    var status: StatusResponse?
    var models: [ModelInfo] = []
    var profiles: [AppProfile] = []
    var history: [HistoryEntry] = []
    var activeApp: ActiveAppResponse?
    var lastError: String?
    var fetchesEnabled = true
    var lastRefreshAt: Date?
    var copiedHistoryId: Int64?
    private var copiedResetTask: Task<Void, Never>?

    func showCopiedHistory(_ id: Int64) {
        copiedResetTask?.cancel()
        copiedHistoryId = id
        copiedResetTask = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(1.2)) } catch { return }
            self?.copiedHistoryId = nil
        }
    }

    var selectedModelId: String {
        settings?.selectedModel ?? status?.selectedModel ?? ""
    }

    var postProcessEnabled: Bool {
        settings?.postProcessEnabled ?? status?.postProcessEnabled ?? false
    }

    var dictationBinding: String {
        let hud = window.hud
        if hud.statusIsRecording { return hud.snapshot.recordingBinding ?? "transcribe" }
        let processed = "transcribe_with_post_process"
        let shortcut = settings?.bindings?[processed]?.currentBinding ?? ""
        return postProcessEnabled && !shortcut.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? processed : "transcribe"
    }

    var activeProfileName: String? {
        guard let id = activeApp?.matchedProfileId, !id.isEmpty else { return nil }
        return profiles.first(where: { $0.id == id })?.name
            ?? settings?.appProfiles?.first(where: { $0.id == id })?.name
    }

    var isStale: Bool {
        guard let lastRefreshAt else { return true }
        return Date().timeIntervalSince(lastRefreshAt) > 5
    }

    func invalidate() {
        lastRefreshAt = nil
    }

    func refreshIfStale(client: ControlApiClient) async {
        guard isStale else { return }
        await refresh(client: client)
    }

    func refresh(client: ControlApiClient) async {
        guard fetchesEnabled else { return }
        do {
            async let status = client.getStatus()
            async let models = client.getModels()
            async let profiles = client.getProfiles()
            async let history = client.getHistory(limit: 8)
            async let activeApp = client.getActiveApp()
            self.status = try await status
            self.models = try await models
            self.profiles = try await profiles
            self.history = try await history.entries
            self.activeApp = try await activeApp
            lastError = nil
            lastRefreshAt = Date()
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }
}

struct MenuBarView: View {
    @Bindable var hud: HudState
    @Bindable var menu: MenuBarModel
    let client: ControlApiClient
    var onOpenWindow: (@MainActor (String) -> Void)? = nil
    var snapshotDate: Date? = nil
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.roseMotion) private var motion

    private var t: L10n { menu.appearance.strings }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 7) {
                Circle().fill(hud.connected ? RoseGlass.moss : RoseGlass.amber)
                    .frame(width: 8, height: 8)
                    .accessibilityLabel(hud.connected ? t("Connected") : t("Offline"))
                Text("Handy").font(.headline)
                if let phase = hud.menuPhaseLabel {
                    Text(phase).font(.caption).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                if let profile = hud.snapshot.profile ?? menu.activeProfileName, !profile.isEmpty {
                    RosePillChip(text: profile)
                }
            }
            if let error = menu.lastError {
                Text(t(error)).font(.caption).foregroundStyle(RoseGlass.amber).lineLimit(3)
            }
            HStack(spacing: 8) {
                tile(voice: false)
                tile(voice: true)
            }
            .disabled(!hud.connected)
            RoseSectionCard(t("Context")) {
                RoseSettingRow(title: t("Model")) {
                    Menu {
                        Picker(t("Model"), selection: modelBinding) {
                            if !menu.models.contains(where: { $0.isDownloaded && $0.id == menu.selectedModelId }) {
                                Text(t("No Model Selected")).tag(menu.selectedModelId)
                            }
                            ForEach(menu.models.filter(\.isDownloaded)) { model in
                                Text(model.name).tag(model.id)
                            }
                        }
                    } label: {
                        Text(menu.models.first { $0.id == menu.selectedModelId }?.name ?? t("No Model Selected"))
                    }
                    .menuStyle(.borderlessButton)
                    .fixedSize()
                    .accessibilityLabel(t("Model"))
                }
                Toggle(t("Post-Processing"), isOn: postProcessBinding)
                    .toggleStyle(RoseSwitchStyle())
            }
            .controlSize(.small)
            .font(.subheadline)
            .disabled(!hud.connected)
            Text(t("Recent Dictations")).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
            if menu.history.isEmpty {
                Text(t("No recent dictations")).font(.caption).foregroundStyle(.secondary)
            } else {
                VStack(spacing: 1) {
                    ForEach(menu.history.prefix(5)) { entry in
                        let copied = menu.copiedHistoryId == entry.id
                        Button { copy(entry) } label: {
                            HStack(spacing: 6) {
                                Image(systemName: copied ? "checkmark" : "doc.on.doc")
                                    .font(.caption2.weight(.semibold))
                                    .foregroundStyle(copied ? RoseGlass.moss : Color.secondary)
                                    .contentTransition(motion.enabled ? .symbolEffect(.replace) : .identity)
                                    .symbolEffect(.bounce, value: motion.enabled && copied)
                                    .accessibilityHidden(true)
                                Text(historyLabel(entry)).lineLimit(1)
                                Spacer(minLength: 4)
                                if copied {
                                    RosePillChip(text: t("Copied"), color: RoseGlass.moss)
                                        .transition(motion.enabled ? .opacity.combined(with: .scale(scale: 0.92)) : .identity)
                                } else if entry.timestamp > 0 {
                                    Text(CompactRelativeTime.format(Date(timeIntervalSince1970: Double(entry.timestamp)),
                                                                    relativeTo: snapshotDate ?? Date(), language: t.language))
                                        .font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                                }
                            }
                            .animation(motion.snappy, value: copied)
                        }
                        .buttonStyle(MenuBarHoverButtonStyle())
                        .help(t("Copy dictation"))
                        .accessibilityLabel(t("Copy dictation") + ", " + historyLabel(entry))
                    }
                }
            }
            Divider()
            HStack(spacing: 4) {
                Button { openWindow(target: "voice-canvas") } label: {
                    Label(t("Canvas"), systemImage: "waveform")
                }
                .help(t("Voice Canvas"))
                Spacer(minLength: 0)
                Button { openWindow(target: "settings") } label: {
                    Label(t("Settings"), systemImage: "gearshape")
                }
                .keyboardShortcut(",", modifiers: .command)
                .help(t("Settings") + "  ⌘,")
                Button { Task { await quitHandy() } } label: {
                    Label(t("Quit"), systemImage: "power")
                }
                .help(t("Quit Handy"))
            }
            .buttonStyle(RosePillButtonStyle(glass: true))
        }
        .padding(13)
        .frame(width: 316)
        .background {
            RoseWindowBackdrop(frosted: false, activeEnergy: hud.statusIsRecording || hud.voiceOrbAnimating)
                .opacity(snapshotDate == nil && !reduceTransparency ? 0.86 : 1)
        }
        .handyAppearance(menu.appearance)
        .task {
            guard snapshotDate == nil else { return }
            await menu.refreshIfStale(client: client)
        }
    }

    private func tile(voice: Bool) -> some View {
        let active = voice ? hud.snapshot.voiceActive : hud.statusIsRecording
        let color = voice ? RoseGlass.cyan : RoseGlass.rose
        let key = voice ? "voice_mode" : menu.dictationBinding
        let title = voice ? t("Voice Tile") : t("Dictate")
        return Button {
            Task {
                do {
                    if voice {
                        if active { _ = try await client.stopConversation() }
                        else { _ = try await client.startConversation() }
                    } else {
                        _ = try await client.toggleDictation(binding: key)
                    }
                    await menu.refresh(client: client)
                } catch {
                    menu.lastError = MainWindowModel.errorMessage(error)
                }
            }
        } label: {
            VStack(alignment: .leading, spacing: 5) {
                HStack {
                    tileSymbol(voice: voice, active: active)
                        .font(.system(size: 17, weight: .semibold)).foregroundStyle(color)
                        .accessibilityHidden(true)
                    Spacer(minLength: 2)
                    KeycapBadge(binding: menu.settings?.bindings?[key]?.currentBinding ?? "")
                }
                Text(active ? t("Stop") : title).font(.headline).lineLimit(1).minimumScaleFactor(0.8)
                Text(voice ? "Hermes · " + t.mode(menu.settings?.voiceHermesMode ?? "hybrid") : titleForDictation)
                    .font(.caption).foregroundStyle(.secondary).lineLimit(1).minimumScaleFactor(0.8)
            }
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .modifier(RoseGlassCard(tint: color, strength: active ? 0.24 : 0.09, highlighted: active))
            .modifier(RoseHoverCard(tint: color))
        }
        .buttonStyle(RoseCardButtonStyle())
        .help(active ? t("Stop") + " · " + title : title)
    }

    @ViewBuilder
    private func tileSymbol(voice: Bool, active: Bool) -> some View {
        if voice {
            Image(systemName: "waveform.circle.fill")
                .symbolEffect(.variableColor.iterative, isActive: active && hud.voiceOrbAnimating && motion.enabled)
        } else {
            Image(systemName: active ? "stop.circle.fill" : "mic.circle.fill")
                .contentTransition(motion.enabled ? .symbolEffect(.replace.downUp) : .identity)
                .symbolEffect(.breathe.pulse, isActive: active && motion.enabled)
                .animation(motion.snappy, value: active)
        }
    }

    private var titleForDictation: String {
        hud.statusIsRecording ? t("Recording") : LanguageCatalog.displayName(
            for: menu.settings?.selectedLanguage ?? "auto", language: t.language
        )
    }

    private func openWindow(target: String) {
        if let onOpenWindow {
            onOpenWindow(target)
        } else {
            Task { _ = try? await client.openWindow(target: target) }
        }
    }

    private func quitHandy() async {
        do {
            _ = try await client.quit()
            menu.lastError = nil
        } catch {
            if hud.connected {
                menu.lastError = MainWindowModel.errorMessage(error)
            } else {
                NSApp.terminate(nil)
            }
        }
    }

    private var modelBinding: Binding<String> {
        Binding(
            get: { menu.selectedModelId },
            set: { modelId in
                Task {
                    guard let model = menu.models.first(where: { $0.id == modelId }) else { return }
                    await menu.window.selectModel(model, client: client)
                    await menu.refresh(client: client)
                }
            }
        )
    }

    private var postProcessBinding: Binding<Bool> {
        Binding(
            get: { menu.postProcessEnabled },
            set: { enabled in
                Task {
                    do {
                        try await menu.window.coordinator.write(optimistic: SettingsPatch(postProcessEnabled: enabled)) { _ in
                            try await client.patchPostProcessEnabled(enabled)
                        }
                    } catch {
                        menu.lastError = MainWindowModel.errorMessage(error)
                    }
                }
            }
        )
    }

    private func historyLabel(_ entry: HistoryEntry) -> String {
        let text = entry.displayText.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.isEmpty { return entry.title.isEmpty ? t("Untitled") : entry.title }
        if text.count <= 42 { return text }
        return String(text.prefix(41)) + "…"
    }

    private func copy(_ entry: HistoryEntry) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(entry.displayText, forType: .string)
        menu.showCopiedHistory(entry.id)
    }
}

extension HudState {
    var statusIsRecording: Bool {
        isRecordingLike || snapshot.phase == "recording"
    }
}
