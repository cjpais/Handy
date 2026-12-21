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
        } catch {
            lastError = String(describing: error)
        }
    }
}

struct MenuBarView: View {
    @Bindable var hud: HudState
    @Bindable var menu: MenuBarModel
    let client: ControlApiClient

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            statusRow
            Divider()
            Button(hud.statusIsRecording ? "Stop Dictation" : "Toggle Dictation") {
                Task {
                    _ = try? await client.toggleDictation(postProcess: menu.postProcessEnabled)
                    await menu.refresh(client: client)
                }
            }
            .disabled(!hud.connected)

            if !menu.models.isEmpty {
                Menu("Model") {
                    ForEach(menu.models.filter(\.isDownloaded)) { model in
                        Button {
                            Task {
                                _ = try? await client.selectModel(model.id)
                                await menu.refresh(client: client)
                            }
                        } label: {
                            if model.id == menu.selectedModelId {
                                Text("✓ \(model.name)")
                            } else {
                                Text(model.name)
                            }
                        }
                    }
                }
            }

            if let profile = hud.snapshot.profile ?? menu.activeProfileName {
                Text("Profile: \(profile)")
                    .foregroundStyle(.secondary)
            }

            Toggle("Post-processing", isOn: postProcessBinding)
                .disabled(!hud.connected)

            Divider()
            if menu.history.isEmpty {
                Text("No recent dictations")
                    .foregroundStyle(.secondary)
            } else {
                ForEach(menu.history.prefix(8)) { entry in
                    Button(historyLabel(entry)) {
                        copy(entry.displayText)
                    }
                }
            }

            Divider()
            Button("Open Settings") {
                Task { _ = try? await client.openWindow(target: "settings") }
            }
            Button("Open Voice Canvas") {
                Task { _ = try? await client.openWindow(target: "voice-canvas") }
            }
        }
        .task {
            await menu.refresh(client: client)
        }
    }

    private var statusRow: some View {
        HStack(spacing: 6) {
            Circle()
                .fill(hud.connected ? Color.green : Color.orange)
                .frame(width: 7, height: 7)
            Text(hud.connected ? "Handy connected" : "Handy offline")
            Spacer()
            if let phase = hud.menuPhaseLabel {
                Text(phase)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(.vertical, 4)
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

    private func copy(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }
}

extension HudState {
    var statusIsRecording: Bool {
        isRecordingLike || snapshot.phase == "recording"
    }
}
