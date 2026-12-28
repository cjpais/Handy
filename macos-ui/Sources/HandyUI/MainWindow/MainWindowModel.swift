import AppKit
import AVFoundation
import Foundation
import Observation

/// Sidebar sections of the native macOS main window. Targets from the backend
/// (`settings`, `voice-canvas`, `onboarding`, …) resolve onto these sections.
enum MainWindowSection: String, CaseIterable, Identifiable, Hashable, Sendable {
    case general
    case history
    case models
    case meetings
    case postProcessing
    case automation
    case voiceMode
    case appearance
    case advanced
    case debug
    case about

    var id: String { rawValue }

    var title: String {
        switch self {
        case .general: return "General"
        case .history: return "History"
        case .models: return "Models"
        case .meetings: return "Meetings"
        case .postProcessing: return "Post-Processing"
        case .automation: return "Automation"
        case .voiceMode: return "Voice Studio"
        case .appearance: return "Appearance"
        case .advanced: return "Advanced"
        case .debug: return "Debug"
        case .about: return "About"
        }
    }

    var systemImage: String {
        switch self {
        case .general: return "gearshape"
        case .history: return "clock.arrow.circlepath"
        case .models: return "cpu"
        case .meetings: return "waveform.badge.mic"
        case .postProcessing: return "wand.and.stars"
        case .automation: return "bolt"
        case .voiceMode: return "waveform.circle"
        case .appearance: return "circle.lefthalf.filled"
        case .advanced: return "slider.horizontal.3"
        case .debug: return "ladybug"
        case .about: return "info.circle"
        }
    }

    static func resolve(target: String) -> MainWindowSection {
        let normalized = target.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        switch normalized {
        case "history":
            return .history
        case "meetings":
            return .meetings
        case "models":
            return .models
        case "post-processing", "post_processing", "postprocessing":
            return .postProcessing
        case "automation":
            return .automation
        case "voice-studio", "voice_studio", "voicestudio",
             "voice-canvas", "voice_canvas", "voice-mode", "voice_mode", "voicemode":
            return .voiceMode
        case "appearance":
            return .appearance
        case "advanced":
            return .advanced
        case "debug":
            return .debug
        case "about":
            return .about
        case "settings", "general", "onboarding":
            return .general
        default:
            return .general
        }
    }
}

enum SidebarGroup: String, CaseIterable, Identifiable {
    case workspace = "Workspace"
    case dictation = "Dictation"
    case application = "Application"

    var id: String { rawValue }

    func sections(debugMode: Bool) -> [MainWindowSection] {
        switch self {
        case .workspace: [.voiceMode, .history, .meetings]
        case .dictation: [.general, .models, .postProcessing, .automation]
        case .application: debugMode ? [.appearance, .advanced, .debug, .about] : [.appearance, .advanced, .about]
        }
    }
}

enum HistoryCommand: Equatable {
    case importFiles
    case export(HistoryExportFormat)
}

enum HistoryFilter: String, CaseIterable {
    case all = "All"
    case saved = "Saved"
    case failed = "Failed"
    case meetings = "Meetings"

    func includes(_ entry: HistoryEntry, meetingIDs: Set<Int64>) -> Bool {
        switch self {
        case .all: true
        case .saved: entry.saved
        case .failed: entry.jobOutcome?.state == "failed"
        case .meetings: meetingIDs.contains(entry.id)
        }
    }
}

enum ModelsFilter: String, CaseIterable, Identifiable, Sendable {
    case all
    case downloaded
    case available
    case recommended

    var id: String { rawValue }

    var title: String {
        switch self {
        case .all: return "All"
        case .downloaded: return "Downloaded"
        case .available: return "Available"
        case .recommended: return "Recommended"
        }
    }
}

struct DownloadProgress: Equatable, Sendable {
    var progress: Float
    var status: String
    var updatedAt: Date = Date()
}

private final class HistoryPlaybackDelegate: NSObject, AVAudioPlayerDelegate, @unchecked Sendable {
    private let id: Int64
    private let onFinish: @Sendable (Int64) -> Void

    init(id: Int64, onFinish: @escaping @Sendable (Int64) -> Void) {
        self.id = id
        self.onFinish = onFinish
    }

    func audioPlayerDidFinishPlaying(_ player: AVAudioPlayer, successfully flag: Bool) {
        onFinish(id)
    }

    func audioPlayerDecodeErrorDidOccur(_ player: AVAudioPlayer, error: Error?) {
        onFinish(id)
    }
}

/// State backing the native SwiftUI main window: settings, audio devices,
/// history, models, live download progress, and transient UI state (no SwiftUI
/// `@State` macros so CLT builds keep working).
@MainActor
@Observable
final class MainWindowModel {
    var connected = false
    var windowVisible = false
    var visibleSection: MainWindowSection? { windowVisible && connected ? selectedSection : nil }
    var noticeRevision: UInt64 = 0
    let hud: HudState
    let voice: VoiceModeModel
    let meetings = MeetingsModel()
    var sidebarCollapsed = false
    var historyCommand: HistoryCommand?
    var navigationLocked: Bool { meetings.isBusy }
    var appearance: AppAppearance { hud.appearance }
    var appLanguage: AppLanguage { appearance.appLanguage }
    var debugMode: Bool { settings?.debugMode == true }
    var status: StatusResponse?
    var modelLoadStatus: ModelLoadStatus? { status?.modelLoadStatus }
    let statusGate = RefreshGate<StatusResponse>()
    let catalogGate = RefreshGate<[ModelInfo]>()
    private let devicesGate = RefreshGate<AudioDevicesResponse>()
    let advanced = AdvancedState()
    let automation = AutomationState()
    let postProcessing = PostProcessingState()
    let debug = DebugState()
    let about = AboutState()
    let scrollOffsets = SectionScrollOffsets()
    @ObservationIgnored private var settingsDates: [MainWindowSection: ContinuousClock.Instant] = [:]
    @ObservationIgnored private var settingsRevision = 0

    func invalidateSettingsPages() {
        settingsRevision &+= 1
        settingsDates.removeAll(keepingCapacity: true)
    }

    func refreshSettingsPage(_ section: MainWindowSection, load: () async -> Bool) async {
        guard visibleSection == section else { return }
        if let date = settingsDates[section], date.duration(to: .now) < .seconds(5) { return }
        let revision = settingsRevision
        if await load(), !Task.isCancelled, revision == settingsRevision { settingsDates[section] = .now }
    }
    let coordinator = SettingsCoordinator()
    var onSettingsChanged: ((SettingsPayload) -> Void)?

    init(hud: HudState = HudState()) {
        self.hud = hud
        voice = VoiceModeModel(appearance: hud.appearance, coordinator: coordinator)
        coordinator.onChange = { [weak self] settings in
            guard let self else { return }
            self.hud.apply(settings: settings)
            self.onSettingsChanged?(settings)
            if !self.debugMode && self.requestedSection == .debug { self.requestedSection = .general }
        }
    }

    let navigation = InterfacePerformance.Navigation()
    private var requestedSection: MainWindowSection = .general
    var selectedSection: MainWindowSection {
        get { requestedSection == .debug && !debugMode ? .general : requestedSection }
        set {
            let target = newValue == .debug && settings != nil && !debugMode ? .general : newValue
            guard !navigationLocked, requestedSection != target else { return }
            if windowVisible { navigation.begin() }
            requestedSection = target
        }
    }

    var settings: SettingsPayload? {
        get { coordinator.value }
        set { coordinator.value = newValue }
    }

    var hasSelectedDownload: Bool {
        !selectedModelId.isEmpty && models.contains { $0.id == selectedModelId && $0.isDownloaded }
    }

    var selectedModelName: String {
        models.first { $0.id == selectedModelId }?.name ?? selectedModelId
    }
    static let historyPageSize = 50
    var audioDevices: AudioDevicesResponse?
    private var historyPage = HistoryPage(entries: [], hasMore: false, nextCursor: nil)
    private var unfilteredPage: HistoryPage?
    private var historyStale = true
    private var pendingChanges: [HistoryChange] = []
    private var historyLookups: [Int64: Task<Void, Never>] = [:]
    var history: [HistoryEntry] { historyPage.entries }
    var historyHasMore: Bool { historyPage.hasMore && historyNextCursor != nil && !historySearchPending }
    var historyNextCursor: Int64? { historyPage.nextCursor }
    var historyScrollID: Int64?
    private(set) var loadingHistory = false
    private(set) var loadingMoreHistory = false
    private(set) var loadingModels = false
    private var historyRequest = 0
    private(set) var loadedHistoryQuery = ""
    var historyQuery = "" {
        didSet {
            guard trimmedHistoryQuery != oldValue.trimmingCharacters(in: .whitespacesAndNewlines) else { return }
            historyScrollID = nil
            if trimmedHistoryQuery.isEmpty, let unfilteredPage {
                historyPage = unfilteredPage
                self.unfilteredPage = nil
                loadedHistoryQuery = ""
            }
            updateLocalResults()
        }
    }
    var historyDropTargeted = false
    var copiedHistoryId: Int64?
    var playingHistoryId: Int64?

    var models: [ModelInfo] = []
    var modelsQuery = ""
    var modelsFilter: ModelsFilter = .all
    var downloadProgress: [String: DownloadProgress] = [:]
    var isRescanningModels = false
    var isUnloadingModel = false

    var recordingShortcut: ShortcutBindingInfo?
    var shortcutCapturePreview = ""
    var needsShortcutModifier = false
    var shortcutCaptureError: String?
    var isCapturingShortcut: Bool { keyMonitor != nil }
    var lastError: String?
    let onboarding = PermissionsOnboardingModel()
    var showPermissionsOnboarding = false
    private var didEvaluateOnboarding = false

    private var playbackRequest = 0
    private var audioPlayer: AVAudioPlayer?
    private var playbackDelegate: HistoryPlaybackDelegate?
    private var keyMonitor: Any?
    private var copiedResetTask: Task<Void, Never>?

    // MARK: - Derived state

    var selectedModelId: String {
        settings?.selectedModel ?? ""
    }

    var shortcutBindings: [ShortcutBindingInfo] {
        let values = Array((settings?.bindings ?? [:]).values)
        let preferredOrder = [
            "transcribe",
            "transcribe_with_post_process",
            "edit_selection",
            "reedit_last",
            "voice_mode",
            "cancel",
        ]
        return values.sorted { lhs, rhs in
            let left = preferredOrder.firstIndex(of: lhs.id) ?? Int.max
            let right = preferredOrder.firstIndex(of: rhs.id) ?? Int.max
            if left != right { return left < right }
            return lhs.name.localizedCaseInsensitiveCompare(rhs.name) == .orderedAscending
        }
    }

    var trimmedHistoryQuery: String { historyQuery.trimmingCharacters(in: .whitespacesAndNewlines) }
    var historySearchPending: Bool { trimmedHistoryQuery != loadedHistoryQuery }
    var historyNeedsRefresh: Bool { historyStale || historySearchPending }
    private var localResults: HistoryPage?
    @ObservationIgnored private var localSearchChanges: [HistoryChange] = []
    @ObservationIgnored private var localSearch: Task<Void, Never>?
    var historyFilter: HistoryFilter = .all {
        didSet { if historyFilter != oldValue { historyScrollID = nil } }
    }
    private(set) var historyRevision = 0
    var historyMeetingIDs: Set<Int64>?
    var hasMoreFilteredHistory: Bool {
        historyHasMore && (historyFilter != .meetings || historyMeetingIDs?.isEmpty == false)
    }
    var filteredHistory: [HistoryEntry] {
        let results = localResults?.entries ?? history
        guard historyFilter != .all else { return results }
        return results.filter { historyFilter.includes($0, meetingIDs: historyMeetingIDs ?? []) }
    }

    private func updateLocalResults() {
        cancelLocalSearch()
        let query = trimmedHistoryQuery
        guard query != loadedHistoryQuery else {
            localResults = nil
            return
        }
        let source = !loadedHistoryQuery.isEmpty && query.localizedCaseInsensitiveContains(loadedHistoryQuery)
            ? historyPage : unfilteredPage ?? historyPage
        guard !query.isEmpty else {
            localResults = source
            return
        }

        var remainingBytes = 32 * 1024
        var scanned = 0
        var matches: [HistoryEntry] = []
        for entry in source.entries.prefix(Self.historyPageSize) {
            remainingBytes -= entry.historySearchByteCount
            guard remainingBytes >= 0 else { break }
            if entry.matchesHistoryQuery(query) { matches.append(entry) }
            scanned += 1
        }
        localResults = HistoryPage(entries: matches, hasMore: source.hasMore, nextCursor: source.nextCursor)
        guard scanned < source.entries.count else { return }

        let remaining = source.entries.dropFirst(scanned)
        localSearch = Task.detached(priority: .userInitiated) { [weak self, matches] in
            var results = matches
            for entry in remaining {
                guard !Task.isCancelled else { return }
                if entry.matchesHistoryQuery(query) { results.append(entry) }
            }
            await self?.publishLocalSearch(results)
        }
    }

    private func publishLocalSearch(_ results: [HistoryEntry]) {
        guard !Task.isCancelled, var page = localResults else { return }
        localSearch = nil
        page.entries = results
        for change in localSearchChanges { page.apply(change, query: trimmedHistoryQuery) }
        localSearchChanges.removeAll()
        localResults = page
    }

    private func cancelLocalSearch() {
        localSearch?.cancel()
        localSearch = nil
        localSearchChanges.removeAll()
    }

    var filteredModels: [ModelInfo] {
        let query = modelsQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        return models.filter { model in
            let matchesFilter: Bool
            switch modelsFilter {
            case .all:
                matchesFilter = true
            case .downloaded:
                matchesFilter = model.isDownloaded
            case .available:
                matchesFilter = !model.isDownloaded
            case .recommended:
                matchesFilter = model.isRecommended
            }
            guard matchesFilter else { return false }
            guard !query.isEmpty else { return true }
            return model.name.localizedCaseInsensitiveContains(query)
                || model.description.localizedCaseInsensitiveContains(query)
                || model.id.localizedCaseInsensitiveContains(query)
                || model.supportedLanguages.contains(where: { $0.localizedCaseInsensitiveContains(query) })
        }
    }

    var downloadedModels: [ModelInfo] {
        filteredModels.filter(\.isDownloaded)
    }

    var availableModels: [ModelInfo] {
        filteredModels.filter { !$0.isDownloaded }
    }

    func downloadState(for model: ModelInfo) -> DownloadProgress? {
        if let record = downloadProgress[model.id] { return record }
        if model.isDownloading {
            let total = Double(model.sizeMb) * 1_000_000
            let normalized = total > 0 ? Float(min(1, max(0, Double(model.partialSize) / total))) : 0
            return DownloadProgress(progress: normalized, status: "downloading")
        }
        return nil
    }

    /// Apply a backend window target: select the matching sidebar section and
    /// present the permissions sheet when the target is onboarding.
    func applyWindowTarget(_ target: String) {
        selectedSection = MainWindowSection.resolve(target: target)
        let normalized = target.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if normalized == "onboarding" {
            showPermissionsOnboarding = true
        }
    }

    /// On first window open, present onboarding when Handy still needs setup
    /// or Accessibility access.
    func evaluateOnboardingPresentation(client: ControlApiClient) async {
        if showPermissionsOnboarding { return }
        guard !didEvaluateOnboarding else { return }
        do {
            let status = try await client.getPermissions()
            didEvaluateOnboarding = true
            if status.needsOnboarding {
                showPermissionsOnboarding = true
            }
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    // MARK: - Refresh

    func invalidateSession() {
        statusGate.invalidate()
        catalogGate.invalidate()
        devicesGate.invalidate()
        invalidateSettingsPages()
        invalidateHistory()
        about.version = nil
    }

    func refresh(for section: MainWindowSection, client: ControlApiClient) async {
        switch section {
        case .general:
            await refreshAudioDevices(client: client, force: false)
        case .history:
            if historyNeedsRefresh { await refreshHistory(client: client) }
        case .models:
            await refreshModels(client: client, force: false)
        case .meetings, .postProcessing, .automation, .voiceMode, .appearance, .advanced, .debug, .about:
            break
        }
    }

    private(set) var recovering = false

    // Reload reads only. Retrying a failed write, import or deletion requires a new user action.
    func recover(client: ControlApiClient) async {
        guard !recovering else { return }
        recovering = true
        defer { recovering = false }
        guard connected else {
            await client.retryConnection()
            return
        }
        let section = selectedSection
        await refreshSettings(client: client)
        guard lastError == nil, visibleSection == section, !Task.isCancelled else { return }
        switch section {
        case .general: await refreshAudioDevices(client: client)
        case .history: await refreshHistory(client: client)
        case .models: await refreshModels(client: client)
        case .meetings:
            await meetings.refreshList(client: client)
            await meetings.refreshDetail(client: client)
        case .voiceMode: await voice.refresh(client: client)
        case .automation: await automation.refresh(client: client)
        case .debug: await debug.refresh(client: client)
        case .about: await about.refresh(client: client)
        case .postProcessing:
            // A full refresh replaces the user's draft fields.
            if postProcessing.settings == nil { await postProcessing.refresh(client: client) }
        case .advanced:
            if advanced.settings == nil { await advanced.refresh(client: client) }
        case .appearance: break
        }
    }

    func refreshSettings(client: ControlApiClient) async {
        do {
            if try await coordinator.read({ try await client.getSettings() }) { lastError = nil }
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    func refreshAudioDevices(client: ControlApiClient, force: Bool = true) async {
        if force { devicesGate.invalidate() }
        do {
            try await devicesGate.refresh(fetch: { try await client.getAudioDevices() }) { [self] devices in
                audioDevices = devices
                lastError = nil
            }
        } catch {
            guard !Task.isCancelled, !(error is CancellationError) else { return }
            lastError = Self.errorMessage(error)
        }
    }

    func invalidateHistory() {
        historyRequest += 1
        historyStale = true
        historyMeetingIDs = nil
        loadingHistory = false
        loadingMoreHistory = false
        unfilteredPage = nil
        cancelLocalSearch()
        pendingChanges.removeAll()
        for lookup in historyLookups.values { lookup.cancel() }
        historyLookups.removeAll()
    }

    func applyHistoryPage(_ page: HistoryPage, query: String, append: Bool) {
        if append {
            historyPage.append(page)
        } else {
            if query.isEmpty {
                unfilteredPage = nil
            } else if loadedHistoryQuery.isEmpty && !historyStale {
                unfilteredPage = historyPage
            }
            historyPage = page
            historyStale = false
        }
        loadedHistoryQuery = query
        for change in pendingChanges { historyPage.apply(change, query: query) }
        pendingChanges.removeAll()
        updateLocalResults()
    }

    func applyHistoryChange(_ change: HistoryChange) {
        if case .deleted(let ids) = change {
            for id in ids { historyLookups.removeValue(forKey: id)?.cancel() }
            if let playingHistoryId, ids.contains(playingHistoryId) { stopPlayback() }
        }
        if loadingHistory || loadingMoreHistory { pendingChanges.append(change) }
        if case .upsert(let entry) = change, entry.id > 0, entry.id > (history.first?.id ?? 0) {
            historyRevision &+= 1
        }
        historyPage.apply(change, query: loadedHistoryQuery)
        unfilteredPage?.apply(change, query: "")
        if localSearch != nil { localSearchChanges.append(change) }
        localResults?.apply(change, query: trimmedHistoryQuery)
    }

    func historyChanged(id: Int64?, deleted: [Int64], client: ControlApiClient) {
        if !deleted.isEmpty { applyHistoryChange(.deleted(deleted)) }
        guard let id else {
            if deleted.isEmpty {
                invalidateHistory()
                if visibleSection == .history { Task { await refreshHistory(client: client) } }
            }
            return
        }
        guard !historyStale || loadingHistory else { return }
        historyLookups[id]?.cancel()
        historyLookups[id] = Task { [weak self] in
            do {
                let entry = try await client.historyEntry(id: id)
                guard !Task.isCancelled, let self else { return }
                historyLookups[id] = nil
                applyHistoryChange(entry.map(HistoryChange.upsert) ?? .deleted([id]))
            } catch {
                guard !Task.isCancelled, let self else { return }
                historyLookups[id] = nil
                historyStale = true
                unfilteredPage = nil
                cancelLocalSearch()
                if visibleSection == .history { await refreshHistory(client: client) }
            }
        }
    }

    func refreshHistory(client: ControlApiClient) async {
        historyRevision &+= 1
        await fetchHistory(client: client, cursor: nil)
    }

    func loadMoreHistory(client: ControlApiClient) async {
        guard !loadingHistory, !loadingMoreHistory, historyHasMore, let cursor = historyNextCursor else { return }
        await fetchHistory(client: client, cursor: cursor)
    }

    private func fetchHistory(client: ControlApiClient, cursor: Int64?) async {
        historyRequest += 1
        let request = historyRequest
        let query = trimmedHistoryQuery
        pendingChanges.removeAll()
        loadingHistory = cursor == nil
        loadingMoreHistory = cursor != nil
        defer {
            if request == historyRequest {
                loadingHistory = false
                loadingMoreHistory = false
                pendingChanges.removeAll()
            }
        }
        do {
            let page = try await client.getHistory(
                limit: Self.historyPageSize,
                cursor: cursor,
                query: query.isEmpty ? nil : query
            )
            guard request == historyRequest, !Task.isCancelled, query == trimmedHistoryQuery else { return }
            applyHistoryPage(page, query: query, append: cursor != nil)
            lastError = nil
        } catch {
            guard request == historyRequest, !Task.isCancelled, query == trimmedHistoryQuery else { return }
            lastError = Self.errorMessage(error)
        }
    }

    func loadStatus(client: ControlApiClient) async throws {
        try await statusGate.refresh(fetch: { try await client.getStatus() }) { [self] value in
            status = value
            about.version = value.version
            about.lastError = nil
        }
    }

    func refreshModelStatus(client: ControlApiClient) async {
        statusGate.invalidate()
        try? await loadStatus(client: client)
    }

    func loadCatalog(client: ControlApiClient) async throws {
        if models.isEmpty { loadingModels = true }
        defer { loadingModels = false }
        try await catalogGate.refresh(maxAge: .seconds(30), fetch: { try await client.getModels() }) { [self] entries in
            if models != entries { models = entries }
            pruneDownloadProgress(against: entries)
        }
    }

    func refreshModels(client: ControlApiClient, force: Bool = true) async {
        if force {
            catalogGate.invalidate()
            statusGate.invalidate()
        }
        do {
            async let status: Void = loadStatus(client: client)
            try await loadCatalog(client: client)
            _ = try? await status
            if force { lastError = nil }
        } catch {
            guard !Task.isCancelled, !(error is CancellationError) else { return }
            lastError = Self.errorMessage(error)
        }
    }

    private func pruneDownloadProgress(against entries: [ModelInfo]) {
        guard !entries.isEmpty else {
            downloadProgress.removeAll()
            return
        }
        let downloadingIds = Set(entries.filter(\.isDownloading).map(\.id))
        for id in Array(downloadProgress.keys) {
            guard let record = downloadProgress[id] else { continue }
            if let entry = entries.first(where: { $0.id == id }) {
                if entry.isDownloaded {
                    downloadProgress.removeValue(forKey: id)
                } else if record.status == "downloading",
                          !downloadingIds.contains(id),
                          Date().timeIntervalSince(record.updatedAt) > 2.0
                {
                    downloadProgress.removeValue(forKey: id)
                }
            } else {
                downloadProgress.removeValue(forKey: id)
            }
        }
    }

    // MARK: - Settings

    func updateSettings(_ patch: SettingsPatch, client: ControlApiClient) async {
        do {
            try await coordinator.write(optimistic: patch) { _ in try await client.patchSettings(patch) }
            lastError = nil
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    func playTestSound(client: ControlApiClient) async {
        do {
            _ = try await client.playTestSound(kind: "start")
            lastError = nil
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    // MARK: - Shortcut capture

    func presentShortcutRecorder(for binding: ShortcutBindingInfo) {
        stopKeyMonitor()
        recordingShortcut = binding
        shortcutCapturePreview = ""
        needsShortcutModifier = false
        shortcutCaptureError = nil
    }

    func beginShortcutCapture(client: ControlApiClient) async {
        guard let binding = recordingShortcut, keyMonitor == nil else { return }
        do {
            _ = try await client.suspendShortcuts(id: binding.id, timeoutSecs: 30)
            shortcutCaptureError = nil
        } catch {
            shortcutCaptureError = Self.errorMessage(error)
        }
        guard recordingShortcut?.id == binding.id else {
            _ = try? await client.resumeShortcuts(id: binding.id)
            return
        }
        installKeyMonitor(client: client)
    }

    func commitShortcut(_ bindingString: String, client: ControlApiClient) async {
        guard let binding = recordingShortcut else {
            stopKeyMonitor()
            return
        }
        stopKeyMonitor()
        await updateShortcut {
            try await client.changeShortcut(id: binding.id, binding: bindingString)
        }
        recordingShortcut = nil
        shortcutCapturePreview = ""
        needsShortcutModifier = false
        shortcutCaptureError = nil
        _ = try? await client.resumeShortcuts(id: binding.id)
    }

    func cancelShortcutRecording(client: ControlApiClient) async {
        stopKeyMonitor()
        shortcutCapturePreview = ""
        needsShortcutModifier = false
        shortcutCaptureError = nil
        guard let binding = recordingShortcut else { return }
        recordingShortcut = nil
        _ = try? await client.resumeShortcuts(id: binding.id)
    }

    func resetShortcut(id: String, client: ControlApiClient) async {
        await updateShortcut { try await client.resetShortcut(id: id) }
    }

    private func updateShortcut(_ send: @escaping @MainActor () async throws -> BindingResponse) async {
        do {
            try await coordinator.write { current in
                let response = try await send()
                self.lastError = response.error
                guard response.success, let updated = response.binding else { return current }
                var next = current
                if next.bindings == nil { next.bindings = [:] }
                next.bindings?[updated.id] = updated
                return next
            }
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    private func installKeyMonitor(client: ControlApiClient) {
        stopKeyMonitor()
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .flagsChanged]) { [weak self] event in
            let type = event.type
            let keyCode = event.keyCode
            let modifiersRawValue = event.modifierFlags.rawValue
            let isRepeat = event.isARepeat
            MainActor.assumeIsolated {
                self?.handleKeyEvent(
                    type: type,
                    keyCode: keyCode,
                    modifiersRawValue: modifiersRawValue,
                    isRepeat: isRepeat,
                    client: client
                )
            }
            return nil
        }
    }

    private func stopKeyMonitor() {
        if let keyMonitor {
            NSEvent.removeMonitor(keyMonitor)
            self.keyMonitor = nil
        }
    }

    private func handleKeyEvent(
        type: NSEvent.EventType,
        keyCode: UInt16,
        modifiersRawValue: UInt,
        isRepeat: Bool,
        client: ControlApiClient
    ) {
        let modifiers = NSEvent.ModifierFlags(rawValue: modifiersRawValue)
        switch type {
        case .flagsChanged:
            needsShortcutModifier = false
            shortcutCapturePreview = ShortcutKeyFormatter.preview(modifiers: modifiers) ?? ""
        case .keyDown:
            if keyCode == 53 {
                stopKeyMonitor()
                Task { await self.cancelShortcutRecording(client: client) }
                return
            }
            if isRepeat { return }
            guard let binding = ShortcutKeyFormatter.binding(
                modifiers: modifiers,
                keyCode: keyCode
            ) else {
                needsShortcutModifier = true
                return
            }
            stopKeyMonitor()
            needsShortcutModifier = false
            shortcutCapturePreview = binding
            Task { await self.commitShortcut(binding, client: client) }
        default:
            break
        }
    }

    // MARK: - History

    func toggleSaved(_ entry: HistoryEntry, client: ControlApiClient) async {
        do {
            let response = try await client.saveHistoryEntry(id: entry.id, saved: !entry.saved)
            applyHistoryChange(.saved(entry.id, response.saved))
            lastError = nil
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    func deleteHistoryEntry(_ entry: HistoryEntry, client: ControlApiClient) async {
        do {
            _ = try await client.deleteHistoryEntry(id: entry.id)
            applyHistoryChange(.deleted([entry.id]))
            lastError = nil
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    func retryHistoryEntry(_ entry: HistoryEntry, client: ControlApiClient) async {
        do {
            _ = try await client.retryHistoryEntry(id: entry.id)
            lastError = nil
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    func cancelHistoryRetry(_ entry: HistoryEntry, client: ControlApiClient) async {
        do {
            _ = try await client.cancelHistoryRetry(id: entry.id)
            lastError = nil
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    func togglePlayback(for entry: HistoryEntry, client: ControlApiClient) async {
        if playingHistoryId == entry.id {
            stopPlayback()
        } else {
            await playHistoryEntry(entry, at: 0, client: client)
        }
    }

    func playHistoryEntry(_ entry: HistoryEntry, at startMs: Int64, client: ControlApiClient) async {
        let seconds = Double(max(0, startMs)) / 1000
        if playingHistoryId == entry.id, let audioPlayer {
            audioPlayer.currentTime = min(seconds, audioPlayer.duration)
            return
        }
        stopPlayback()
        let request = playbackRequest
        do {
            let response = try await client.historyAudioPath(id: entry.id)
            guard request == playbackRequest, !Task.isCancelled else { return }
            let url = URL(fileURLWithPath: response.path)
            let player = try AVAudioPlayer(contentsOf: url)
            let delegate = HistoryPlaybackDelegate(id: entry.id) { [weak self] id in
                Task { @MainActor in
                    guard let self else { return }
                    if self.playingHistoryId == id {
                        self.stopPlayback()
                    }
                }
            }
            player.delegate = delegate
            player.prepareToPlay()
            player.currentTime = min(seconds, player.duration)
            guard player.play() else {
                lastError = "Could not play the recording."
                return
            }
            audioPlayer = player
            playbackDelegate = delegate
            playingHistoryId = entry.id
            lastError = nil
        } catch {
            guard request == playbackRequest, !Task.isCancelled else { return }
            lastError = Self.errorMessage(error)
        }
    }

    func stopPlayback() {
        playbackRequest += 1
        audioPlayer?.stop()
        audioPlayer = nil
        playbackDelegate = nil
        playingHistoryId = nil
    }

    func copyHistoryEntry(_ entry: HistoryEntry) {
        let text = entry.displayText
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        copiedHistoryId = entry.id
        copiedResetTask?.cancel()
        copiedResetTask = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 1_200_000_000)
            guard !Task.isCancelled else { return }
            if self?.copiedHistoryId == entry.id {
                self?.copiedHistoryId = nil
            }
        }
    }

    // MARK: - Models

    @discardableResult
    func downloadModel(_ model: ModelInfo, client: ControlApiClient) async -> Bool {
        do {
            downloadProgress[model.id] = DownloadProgress(progress: 0, status: "downloading")
            let response = try await client.downloadModel(model.id)
            if !response.queued { downloadProgress.removeValue(forKey: model.id) }
            lastError = nil
            await refreshModels(client: client)
            return true
        } catch {
            downloadProgress.removeValue(forKey: model.id)
            lastError = Self.errorMessage(error)
            return false
        }
    }

    func cancelModelDownload(_ model: ModelInfo, client: ControlApiClient) async {
        do {
            _ = try await client.cancelModelDownload(id: model.id)
            downloadProgress.removeValue(forKey: model.id)
            lastError = nil
            await refreshModels(client: client)
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    @discardableResult
    func selectModel(_ model: ModelInfo, client: ControlApiClient) async -> Bool {
        do {
            try await coordinator.write { current in
                var next = current
                next.selectedModel = try await client.selectModel(model.id).selectedModel
                return next
            }
            lastError = nil
            await refreshModels(client: client)
            return true
        } catch {
            lastError = Self.errorMessage(error)
            return false
        }
    }

    func deleteModel(_ model: ModelInfo, client: ControlApiClient) async {
        do {
            _ = try await client.deleteModel(id: model.id)
            downloadProgress.removeValue(forKey: model.id)
            lastError = nil
            await refreshModels(client: client)
            await refreshSettings(client: client)
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    func unloadModel(client: ControlApiClient) async {
        isUnloadingModel = true
        defer { isUnloadingModel = false }
        do {
            _ = try await client.unloadModel()
            await refreshModelStatus(client: client)
            lastError = nil
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    func rescanModels(client: ControlApiClient) async {
        isRescanningModels = true
        defer { isRescanningModels = false }
        do {
            _ = try await client.rescanModels()
            lastError = nil
            await refreshModels(client: client)
        } catch {
            lastError = Self.errorMessage(error)
        }
    }

    func applyModelDownloadProgress(modelId: String, progress: Float, status: String) {
        if status == "failed", showPermissionsOnboarding {
            onboarding.lastError = "The model download failed. Please try again."
        }
        if status == "downloading" {
            let clamped = progress.isFinite ? min(1, max(0, progress)) : 0
            downloadProgress[modelId] = DownloadProgress(progress: clamped, status: status)
        } else {
            downloadProgress.removeValue(forKey: modelId)
        }
    }

    // MARK: - Helpers

    nonisolated static func errorMessage(_ error: Error) -> String {
        if let apiError = error as? ControlApiError {
            switch apiError {
            case .discoveryMissing:
                return "Handy is not running or the native UI IPC is unavailable."
            case .invalidDiscovery:
                return "Handy's UI discovery file is invalid."
            case .unauthorized:
                return "Not authorized to talk to Handy."
            case .forbidden:
                return "Handy refused the request."
            case .httpStatus(_, let message):
                return message
            case .invalidResponse:
                return "Handy returned an unexpected response."
            case .cancelled:
                return "Request cancelled."
            }
        }
        return error.localizedDescription
    }
}
