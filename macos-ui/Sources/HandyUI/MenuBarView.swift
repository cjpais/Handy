import AppKit
import SwiftUI

@MainActor
@Observable
final class MenuBarModel {
    var status: StatusResponse?
    var models: [ModelInfo] = []
    var profiles: [AppProfile] = []
    var history: [HistoryEntry] = []
    var settings: SettingsPayload?
    var activeApp: ActiveAppResponse?
    var lastError: String?
    var fetchesEnabled = true
    var lastRefreshAt: Date?
    var copiedHistoryId: Int64?

    var selectedModelId: String {
        settings?.selectedModel ?? status?.selectedModel ?? ""
    }

    var postProcessEnabled: Bool {
        settings?.postProcessEnabled ?? status?.postProcessEnabled ?? false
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
            async let settings = client.getSettings()
            async let activeApp = client.getActiveApp()
            self.status = try await status
            self.models = try await models
            self.profiles = try await profiles
            self.history = try await history.entries
            self.settings = try await settings
            self.activeApp = try await activeApp
            lastError = nil
            lastRefreshAt = Date()
        } catch {
            lastError = String(describing: error)
        }
    }
}

struct MenuBarView: View {
    @Bindable var hud: HudState
    @Bindable var menu: MenuBarModel
    let client: ControlApiClient
    var onOpenWindow: (@MainActor (String) -> Void)? = nil
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    var body: some View {
        HudGlassContainer(enabled: !reduceTransparency) {
            VStack(alignment: .leading, spacing: 10) {
                statusRow
                if let error = menu.lastError, !error.isEmpty {
                    Text(error)
                        .font(.caption)
                        .foregroundStyle(.orange)
                        .padding(8)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(
                            RoundedRectangle(cornerRadius: HudGlass.menuButtonRadius, style: .continuous)
                                .fill(Color.orange.opacity(0.12))
                        )
                }

                HStack(spacing: 8) {
                    Button(hud.statusIsRecording ? "Stop Dictation" : "Toggle Dictation") {
                        Task {
                            _ = try? await client.toggleDictation(postProcess: menu.postProcessEnabled)
                            await menu.refresh(client: client)
                        }
                    }
                    .buttonStyle(MenuBarHoverButtonStyle())
                    .disabled(!hud.connected)
                    .help(hud.statusIsRecording ? "Stop Dictation" : "Toggle Dictation")
                    Button(hud.snapshot.voiceActive ? "Stop Voice Mode" : "Start Voice Mode") {
                        Task {
                            if hud.snapshot.voiceActive {
                                _ = try? await client.stopConversation()
                            } else {
                                _ = try? await client.startConversation()
                            }
                            await menu.refresh(client: client)
                        }
                    }
                    .buttonStyle(MenuBarHoverButtonStyle())
                    .disabled(!hud.connected)
                    .help(hud.snapshot.voiceActive ? "Stop Voice Mode" : "Start Voice Mode")
                }

                if !menu.models.isEmpty {
                    Picker("Model", selection: modelBinding) {
                        ForEach(menu.models.filter(\.isDownloaded)) { model in
                            Text(model.name).tag(model.id)
                        }
                    }
                    .font(.subheadline)
                    .disabled(!hud.connected)
                }

                if let profile = hud.snapshot.profile ?? menu.activeProfileName {
                    Text(profile)
                        .font(.caption.weight(.semibold))
                        .padding(.horizontal, 8)
                        .padding(.vertical, 3)
                        .background(Capsule().fill(Color.primary.opacity(0.08)))
                }

                Toggle("Post-processing", isOn: postProcessBinding)
                    .font(.subheadline)
                    .disabled(!hud.connected)

                Divider()
                if menu.history.isEmpty {
                    Text("No recent dictations")
                        .foregroundStyle(.secondary)
                        .font(.caption)
                } else {
                    ForEach(menu.history.prefix(8)) { entry in
                        Button {
                            copy(entry)
                        } label: {
                            HStack {
                                Text(historyLabel(entry))
                                    .font(.subheadline)
                                    .lineLimit(1)
                                Spacer()
                                if menu.copiedHistoryId == entry.id {
                                    Text("Copied")
                                        .font(.caption.weight(.medium))
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                        .buttonStyle(MenuBarHoverButtonStyle(fillOpacity: 0.06))
                        .help("Copy dictation")
                        .accessibilityLabel("Copy dictation, \(historyLabel(entry))")
                    }
                }

                Divider()
                HStack {
                    Button("Open Settings") {
                        openWindow(target: "settings")
                    }
                    .buttonStyle(MenuBarHoverButtonStyle())
                    .help("Open Settings")
                    Spacer()
                    Button("Open Voice Canvas") {
                        openWindow(target: "voice-canvas")
                    }
                    .buttonStyle(MenuBarHoverButtonStyle())
                    .help("Open Voice Canvas")
                }

                Divider()
                Button("Quit Handy") {
                    Task { await quitHandy() }
                }
                .buttonStyle(MenuBarHoverButtonStyle())
                .help("Quit Handy")
            }
        }
        .padding(12)
        .frame(width: 300)
        .menuBarGlass(reduceTransparency: reduceTransparency)
        .task {
            await menu.refreshIfStale(client: client)
        }
    }

    private var statusRow: some View {
        HStack(spacing: 6) {
            Circle()
                .fill(hud.connected ? Color.green : Color.orange)
                .frame(width: 7, height: 7)
                .accessibilityHidden(true)
            Text(hud.connected ? "Handy connected" : "Handy offline")
                .font(.subheadline.weight(.semibold))
            Spacer()
            if let phase = hud.menuPhaseLabel {
                Text(phase)
                    .foregroundStyle(.secondary)
                    .font(.caption)
            }
        }
        .accessibilityElement(children: .combine)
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
                menu.lastError = String(describing: error)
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
                    _ = try? await client.selectModel(modelId)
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
                    _ = try? await client.patchPostProcessEnabled(enabled)
                    await menu.refresh(client: client)
                }
            }
        )
    }

    private func historyLabel(_ entry: HistoryEntry) -> String {
        let text = entry.displayText.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.isEmpty { return entry.title.isEmpty ? "Untitled" : entry.title }
        if text.count <= 42 { return text }
        return String(text.prefix(41)) + "…"
    }

    private func copy(_ entry: HistoryEntry) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(entry.displayText, forType: .string)
        menu.copiedHistoryId = entry.id
        Task {
            try? await Task.sleep(nanoseconds: 1_200_000_000)
            if menu.copiedHistoryId == entry.id {
                menu.copiedHistoryId = nil
            }
        }
    }
}

extension HudState {
    var statusIsRecording: Bool {
        isRecordingLike || snapshot.phase == "recording"
    }
}
