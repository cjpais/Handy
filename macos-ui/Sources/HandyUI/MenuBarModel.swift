import AppKit
import Observation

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
    var visible = false
    var recentsExpanded = false
    var recentQuery = ""
    var matchingRecents: [HistoryEntry] {
        let query = recentQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty else { return history }
        return history.filter {
            $0.displayText.localizedStandardContains(query)
                || $0.transcriptionText.localizedStandardContains(query)
                || $0.title.localizedStandardContains(query)
        }
    }
    var activeApp: ActiveAppResponse?
    var lastError: String?
    var fetchesEnabled = true
    var lastRefreshAt: Date?
    var copiedHistoryId: Int64?
    private var copiedResetTask: Task<Void, Never>?
    private var refreshID = 0
    private var historyID = 0
    private(set) var refreshing = false
    private(set) var refreshingHistory = false
    private(set) var historyError: String?
    private(set) var refreshError: String?
    private(set) var copiedLast = false

    enum Action: Equatable {
        case copyLast, microphone, processing, load(String), unload, dictate, voice
    }
    private(set) var pending: Action?

    var selectedModelId: String { settings?.selectedModel ?? status?.selectedModel ?? "" }
    var selectedMicrophone: AudioDeviceSelection {
        let raw = settings != nil ? settings?.selectedMicrophone : status?.selectedMicrophone
        return AudioDeviceSelection.resolve(raw, in: microphones)
    }
    var microphones: [AudioDeviceInfo] {
        status?.availableMicrophones ?? window.audioDevices?.microphones ?? []
    }
    var postProcessEnabled: Bool { settings?.postProcessEnabled ?? status?.postProcessEnabled ?? false }
    var automaticProcessingEnabled: Bool {
        if let id = activeApp?.matchedProfileId,
           let value = profiles.first(where: { $0.id == id })?.postProcessEnabled {
            return value
        }
        return postProcessEnabled
    }
    var paused: Bool { status?.postProcessPaused == true }
    var dictationBinding: String {
        let hud = window.hud
        if hud.statusIsRecording { return hud.snapshot.recordingBinding ?? "transcribe" }
        let processed = "transcribe_with_post_process"
        let shortcut = settings?.bindings?[processed]?.currentBinding ?? ""
        return !paused && postProcessEnabled && !shortcut.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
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

    func invalidate() { lastRefreshAt = nil }

    func refreshIfStale(client: ControlApiClient) async {
        guard isStale, !refreshing else { return }
        await refresh(client: client)
    }

    func refreshHistory(client: ControlApiClient) async {
        guard fetchesEnabled else { return }
        historyID += 1
        let request = historyID
        refreshingHistory = true
        defer { if request == historyID { refreshingHistory = false } }
        do {
            let page = try await client.getHistory(limit: 12)
            guard request == historyID else { return }
            history = page.entries.filter { $0.sourceName == nil && !$0.displayText.isEmpty }
            historyError = nil
        } catch {
            guard request == historyID, !Task.isCancelled else { return }
            historyError = MainWindowModel.errorMessage(error)
        }
    }

    func refresh(client: ControlApiClient) async {
        guard fetchesEnabled else { return }
        refreshID += 1
        let request = refreshID
        refreshing = true
        defer { if request == refreshID { refreshing = false } }
        async let recent: Void = refreshHistory(client: client)
        do {
            async let status = client.getStatus()
            async let models = client.getModels()
            async let profiles = client.getProfiles()
            async let activeApp = client.getActiveApp()
            let current = try await status
            guard request == refreshID, !Task.isCancelled else { return }
            self.status = current
            window.modelLoadStatus = current.modelLoadStatus
            let (catalog, rules, app) = try await (models, profiles, activeApp)
            guard request == refreshID, !Task.isCancelled else { return }
            self.models = catalog
            self.profiles = rules
            self.activeApp = app
            refreshError = nil
            lastRefreshAt = Date()
        } catch {
            guard request == refreshID, !Task.isCancelled else { return }
            refreshError = MainWindowModel.errorMessage(error)
            invalidate()
        }
        await recent
    }

    func perform(_ action: Action, operation: @MainActor () async throws -> Void) async {
        guard pending == nil else { return }
        pending = action
        lastError = nil
        defer { pending = nil }
        do { try await operation() }
        catch { lastError = MainWindowModel.errorMessage(error) }
    }

    func togglePause(client: ControlApiClient) async {
        let next = !paused
        await perform(.processing) {
            _ = try await client.setPostProcessPaused(next)
            // Ignore any status read started before the acknowledgement.
            refreshID += 1
            refreshing = false
            status?.postProcessPaused = next
            invalidate()
        }
    }

    func changeMicrophone(_ selection: AudioDeviceSelection, client: ControlApiClient) async {
        guard selection != selectedMicrophone else { return }
        let patch = SettingsPatch(["selected_microphone": selection.patchValue])
        await save(.microphone, patch: patch, client: client)
    }

    func setProcessingEnabled(_ enabled: Bool, client: ControlApiClient) async {
        await save(.processing, patch: SettingsPatch(postProcessEnabled: enabled), client: client)
    }

    private func save(_ action: Action, patch: SettingsPatch, client: ControlApiClient) async {
        await perform(action) {
            try await window.coordinator.write(optimistic: patch) { _ in try await client.patchSettings(patch) }
        }
    }

    func copyLast(client: ControlApiClient) async {
        await perform(.copyLast) {
            guard let entry = try await client.lastDictation() else {
                lastError = "No recent dictations"
                return
            }
            copy(entry, last: true)
        }
    }

    func copy(_ entry: HistoryEntry, last: Bool = false) {
        let text = entry.displayText
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            lastError = "No recent dictations"
            return
        }
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        guard pasteboard.setString(text, forType: .string) else {
            lastError = "Could not copy dictation"
            return
        }
        lastError = nil
        copiedResetTask?.cancel()
        copiedHistoryId = entry.id
        copiedLast = last
        copiedResetTask = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(1.2)) } catch { return }
            self?.copiedHistoryId = nil
            self?.copiedLast = false
        }
    }
}
