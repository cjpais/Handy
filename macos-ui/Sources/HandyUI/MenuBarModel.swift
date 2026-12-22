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

    var status: StatusResponse? {
        get { window.status }
        set { window.status = newValue }
    }
    var models: [ModelInfo] { window.models }
    private var profiles: [AppProfile] { settings?.appProfiles ?? [] }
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
    private var lastRefreshAt: ContinuousClock.Instant?
    private var recentsDirty = true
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
        case copyLast, microphone, language, translation, processing, load(String), unload, dictate, voice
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
    var selectedLanguage: String {
        settings?.selectedLanguage ?? status?.selectedLanguage ?? LanguageCatalog.auto
    }
    var nativeEditorEnabled: Bool { settings?.nativeEditorEnabled ?? false }
    var translationEnabled: Bool {
        if nativeEditorEnabled {
            return settings?.nativeEditorTranslationEnabled ?? true
        }
        return settings?.translateToEnglish ?? false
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
    }

    var isStale: Bool {
        guard let lastRefreshAt else { return true }
        return lastRefreshAt.duration(to: .now) > .seconds(5)
    }

    func invalidate() {
        historyID += 1
        refreshingHistory = false
        recentsDirty = true
    }

    func invalidateContext() { lastRefreshAt = nil }

    func refreshIfStale(client: ControlApiClient) async {
        guard !refreshing else { return }
        if isStale {
            await refresh(client: client)
        } else if recentsDirty && !refreshingHistory {
            await refreshHistory(client: client)
        }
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
            recentsDirty = false
            historyError = nil
        } catch {
            guard request == historyID, !Task.isCancelled else { return }
            recentsDirty = true
            historyError = MainWindowModel.errorMessage(error)
        }
    }

    func refresh(client: ControlApiClient) async {
        guard fetchesEnabled else { return }
        refreshID += 1
        let request = refreshID
        refreshing = true
        defer { if request == refreshID { refreshing = false } }
        async let recent: Void = refreshRecentsIfNeeded(client: client)
        do {
            async let status: Void = window.loadStatus(client: client)
            async let catalog: Void = window.loadCatalog(client: client)
            async let activeApp = client.getActiveApp()
            let (_, _, app) = try await (status, catalog, activeApp)
            guard request == refreshID, !Task.isCancelled else { return }
            self.activeApp = app
            refreshError = nil
            lastRefreshAt = .now
        } catch {
            guard request == refreshID, !Task.isCancelled, !(error is CancellationError) else { return }
            refreshError = MainWindowModel.errorMessage(error)
            invalidateContext()
        }
        await recent
    }

    private func refreshRecentsIfNeeded(client: ControlApiClient) async {
        if recentsDirty && !refreshingHistory { await refreshHistory(client: client) }
    }

    func perform(_ action: Action, operation: @MainActor () async throws -> Void) async {
        guard pending == nil else { return }
        InterfacePerformance.measure("Menu action feedback", budget: InterfacePerformance.feedbackBudget) {
            pending = action
            lastError = nil
        }
        defer { pending = nil }
        do { try await operation() }
        catch { lastError = MainWindowModel.errorMessage(error) }
    }

    func togglePause(client: ControlApiClient) async {
        let next = !paused
        await perform(.processing) {
            _ = try await client.setPostProcessPaused(next)
            // Ignore any status read started before the acknowledgement.
            window.statusGate.invalidate()
            status?.postProcessPaused = next
            invalidateContext()
        }
    }

    func changeMicrophone(_ selection: AudioDeviceSelection, client: ControlApiClient) async {
        guard selection != selectedMicrophone else { return }
        let patch = SettingsPatch(["selected_microphone": selection.patchValue])
        await save(.microphone, patch: patch, client: client)
    }

    func setLanguage(_ code: String, client: ControlApiClient) async {
        guard code != selectedLanguage else { return }
        await save(.language, patch: SettingsPatch(["selected_language": .string(code)]), client: client)
    }

    func setTranslationEnabled(_ enabled: Bool, client: ControlApiClient) async {
        await save(.translation, patch: translationPatch(enabled), client: client)
    }

    func translationPatch(_ enabled: Bool) -> SettingsPatch {
        var fields: [String: SettingsPatchValue]
        if nativeEditorEnabled {
            fields = ["native_editor_translation_enabled": .bool(enabled)]
            if !enabled && settings?.translateToEnglish == true {
                fields["translate_to_english"] = .bool(false)
            }
        } else {
            fields = ["translate_to_english": .bool(enabled)]
        }
        return SettingsPatch(fields)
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
