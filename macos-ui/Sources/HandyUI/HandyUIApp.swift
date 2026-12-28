import AppKit
import Darwin
import Observation
import SwiftUI

private enum UiClientEvent: Sendable {
    case connected
    case disconnected
    case envelope(UiEventEnvelope)
}

struct LaunchOptions: Equatable, Sendable {
    var engineArguments: [String] = []

    var execEngine: Bool {
        engineArguments.first == "mcp-stdio"
    }

    var headless: Bool {
        execEngine || engineArguments.contains {
            ["--help", "-h", "--version", "-V", "--list-devices", "--list-models", "--cancel",
             "--transcribe-file"].contains($0) || $0.hasPrefix("--transcribe-file=") || $0.hasPrefix("-f")
        }
    }

    func showMenuBar(settings: SettingsPayload?) -> Bool {
        !engineArguments.contains("--no-tray") && settings?.showTrayIcon != false
    }

    func showWindow(settings: SettingsPayload?, needsOnboarding: Bool) -> Bool {
        needsOnboarding || (!engineArguments.contains("--start-hidden") && settings?.startHidden != true)
    }

    static func parse(_ arguments: [String] = CommandLine.arguments) -> LaunchOptions {
        var options = LaunchOptions()
        for arg in arguments.dropFirst() where !arg.hasPrefix("-psn_") {
            options.engineArguments.append(arg)
        }
        return options
    }
}

@MainActor
final class AppRuntime {
    let options: LaunchOptions
    let hud = HudState()
    let menu: MenuBarModel
    let windowModel: MainWindowModel
    let client: ControlApiClient
    let mainWindow: MainWindowController
    let mainMenu: MainMenu
    let windowRouter: WindowRequestRouter
    let notifications: HandyNotificationManager
    var panel: NotchPanelController?
    private var statusItem: NSStatusItem?
    private let popover = NSPopover()
    private var presentedLaunch = false
    private var signalSources: [DispatchSourceSignal] = []
    private var meterTask: Task<Void, Never>?
    private var envelopeTask: Task<Void, Never>?
    private var lastPhase: String?
    private var pendingDeepLinks: [HandyDeepLink] = []
    private var pendingAudioImportPaths: [String] = []
    private var lastTranscript: String?
    private var preFocusTranslation: Bool?
    private var preFocusPaused: Bool?

    init(options: LaunchOptions, enginePID: Int32) {
        self.options = options
        let windowModel = MainWindowModel(hud: hud)
        menu = MenuBarModel(window: windowModel)
        let client = ControlApiClient(enginePID: enginePID)
        let mainWindow = MainWindowController(model: windowModel, client: client)
        self.windowModel = windowModel
        self.client = client
        self.mainWindow = mainWindow
        mainMenu = MainMenu(window: mainWindow)
        self.windowRouter = WindowRequestRouter(
            open: { [weak mainWindow] target in
                mainWindow?.open(target: target)
            },
            ack: { [client] id in
                _ = try? await client.ackWindow(id: id)
            }
        )
        notifications = HandyNotificationManager(
            client: client,
            mainWindow: mainWindow,
            windowModel: windowModel
        )
    }

    private func syncLanguage() {
        let language = windowModel.appLanguage
        HandyIntentBridge.updateLanguage(language)
        notifications.registerCategories(language: language)
    }

    private func updateMenuBar(settings: SettingsPayload?) {
        let enabled = options.showMenuBar(settings: settings)
        guard statusItem == nil || !enabled else { return }
        mainWindow.hasMenuBar = enabled
        menu.fetchesEnabled = enabled
        if !mainWindow.isOpen { NSApp.setActivationPolicy(enabled ? .accessory : .regular) }
        if enabled, statusItem == nil {
            let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
            if let button = item.button {
                button.image = NSImage(systemSymbolName: "waveform", accessibilityDescription: "Handy")
                let dropView = StatusItemDropView(frame: button.bounds)
                dropView.autoresizingMask = [.width, .height]
                dropView.button = button
                dropView.onDrop = { [weak self] paths in
                    self?.importAudioFiles(paths)
                }
                dropView.onLeftClick = { [weak self] in
                    self?.togglePopover()
                }
                dropView.onRightClick = { [weak self] in
                    self?.showStatusMenu()
                }
                button.addSubview(dropView)
            }
            statusItem = item
            applyStatusAppearance()
        } else if !enabled, let statusItem {
            popover.performClose(nil)
            NSStatusBar.system.removeStatusItem(statusItem)
            self.statusItem = nil
        }
    }

    private func togglePopover() {
        guard let button = statusItem?.button else { return }
        if popover.isShown {
            popover.performClose(nil)
            return
        }
        InterfacePerformance.measure("Open menu", budget: InterfacePerformance.menuBudget) {
            if popover.contentViewController == nil {
                let view = MenuBarView(hud: hud, menu: menu, client: client) { [weak self] target in
                    self?.popover.performClose(nil)
                    self?.mainWindow.open(target: target)
                }
                popover.behavior = .transient
                popover.animates = false
                popover.contentViewController = NSHostingController(rootView: view)
            }
            popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
        }
    }

    private func showStatusMenu() {
        guard let button = statusItem?.button else { return }
        popover.performClose(nil)
        let statusMenu = HandyStatusMenu.makeMenu(
            t: hud.appearance.strings,
            state: HandyStatusMenu.State(
                dictationActive: hud.isRecordingLike,
                paused: menu.paused,
                translationEnabled: menu.translationEnabled,
                hasRecentTranscript: currentLastTranscript != nil
            ),
            actions: HandyStatusMenu.Actions(
                toggleDictation: { [weak self] in self?.handle(deepLink: .toggleDictation) },
                togglePause: { [weak self] in self?.handle(deepLink: .togglePostProcessPause) },
                toggleTranslation: { [weak self] in self?.handle(deepLink: .toggleTranslation) },
                copyLast: { [weak self] in self?.handle(deepLink: .copyLastTranscript) },
                openHandy: { [weak self] in
                    guard let self else { return }
                    self.mainWindow.open(section: self.windowModel.selectedSection)
                },
                openHistory: { [weak self] in self?.mainWindow.open(section: .history) },
                openVoiceStudio: { [weak self] in self?.mainWindow.open(section: .voiceMode) },
                quit: { NSApp.terminate(nil) }
            )
        )
        statusMenu.popUp(positioning: nil, at: NSPoint(x: 0, y: button.bounds.height + 4), in: button)
    }

    private var currentLastTranscript: String? {
        if let lastTranscript,
           !lastTranscript.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return lastTranscript
        }
        if let recent = menu.history.first?.displayText,
           !recent.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            return recent
        }
        return nil
    }

    private func syncLastTranscriptFromRecents() {
        guard lastTranscript?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true else { return }
        if let recent = menu.history.first?.displayText,
           !recent.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            lastTranscript = recent
        }
    }

    private func copyToPasteboard(_ text: String) -> Bool {
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        return pasteboard.setString(text, forType: .string)
    }

    private func observeStatusAppearance() {
        withObservationTracking {
            _ = hud.snapshot.phase
            _ = menu.paused
        } onChange: { [weak self] in
            Task { @MainActor [weak self] in
                self?.statusAppearanceChanged()
            }
        }
    }

    private func statusAppearanceChanged() {
        applyStatusAppearance()
        observeStatusAppearance()
    }

    private func applyStatusAppearance() {
        let phase = hud.snapshot.phase
        statusItem?.button?.image = NSImage(
            systemSymbolName: HandyStatusIcon.symbolName(paused: menu.paused, recording: hud.isRecordingLike),
            accessibilityDescription: "Handy"
        )
        guard phase != lastPhase else { return }
        if phase == "recording" && lastPhase != "recording" {
            HandyHaptics.dictationStarted()
        } else if phase == "completed" {
            HandyHaptics.dictationCompleted()
        }
        lastPhase = phase
    }

    func handle(deepLink: HandyDeepLink, fromExternalURL: Bool = false) {
        if fromExternalURL && deepLink.requiresConfirmation {
            let alert = NSAlert()
            alert.alertStyle = .warning
            alert.messageText = hud.appearance.strings("Run this action from an external link?")
            alert.informativeText = hud.appearance.strings(deepLink.confirmationDescription)
            alert.addButton(withTitle: hud.appearance.strings("Allow"))
            alert.addButton(withTitle: hud.appearance.strings("Cancel"))
            NSApp.activate(ignoringOtherApps: true)
            guard alert.runModal() == .alertFirstButtonReturn else { return }
        }
        guard hud.connected else {
            pendingDeepLinks.append(deepLink)
            return
        }
        switch deepLink {
        case .openSection(let section):
            mainWindow.open(section: section)
        case .toggleDictation:
            let binding = menu.dictationBinding
            Task { [client] in
                _ = try? await client.toggleDictation(binding: binding)
            }
        case .toggleTranslation:
            let enabled = !menu.translationEnabled
            Task { [weak self] in
                guard let self else { return }
                await self.menu.setTranslationEnabled(enabled, client: self.client)
            }
        case .togglePostProcessPause:
            Task { [weak self] in
                guard let self else { return }
                await self.menu.togglePause(client: self.client)
            }
        case .copyLastTranscript:
            Task { [weak self] in
                _ = try? await self?.copyLastTranscript()
            }
        }
    }

    @discardableResult
    func copyLastTranscript() async throws -> String {
        if let text = currentLastTranscript {
            guard copyToPasteboard(text) else {
                throw HandyIntentError.engineFailed("Could not copy the last transcript.")
            }
            return text
        }
        var lastError: Error?
        do {
            if let entry = try await client.lastDictation(),
               !entry.displayText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                lastTranscript = entry.displayText
                menu.copy(entry, last: true)
                return entry.displayText
            }
        } catch {
            lastError = error
        }
        do {
            let page = try await client.getHistory(limit: 1)
            if let entry = page.entries.first,
               !entry.displayText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                lastTranscript = entry.displayText
                menu.copy(entry, last: true)
                return entry.displayText
            }
        } catch {
            lastError = error
        }
        if let lastError {
            throw HandyIntentError.engineFailed(MainWindowModel.errorMessage(lastError))
        }
        throw HandyIntentError.noTranscript
    }

    private func notifyBackgroundTranscription(entryId: Int64, client: ControlApiClient, windowModel: MainWindowModel) {
        Task { [weak self, weak windowModel] in
            guard let entry = try? await client.historyEntry(id: entryId),
                  !Task.isCancelled,
                  windowModel?.windowVisible != true else { return }
            let preview = entry.displayText.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !preview.isEmpty else { return }
            // File and meeting imports carry a source name and notify even
            // during live dictation. Live dictation waits for an idle HUD.
            if entry.sourceName == nil, self?.hud.snapshot.phase != "idle" { return }
            self?.notifications.notifyTranscriptionDone(entryId: entryId, preview: preview)
        }
    }

    func applyFocusFilter(englishTranslation: Bool?, pausePostProcessing: Bool?) async throws {
        if let translation = englishTranslation {
            if preFocusTranslation == nil {
                preFocusTranslation = menu.translationEnabled
            }
            try await applyFocusTranslation(translation)
        } else if let previous = preFocusTranslation {
            preFocusTranslation = nil
            try await applyFocusTranslation(previous)
        }

        if let pause = pausePostProcessing {
            if preFocusPaused == nil {
                preFocusPaused = menu.paused
            }
            try await applyFocusPause(pause)
        } else if let previous = preFocusPaused {
            preFocusPaused = nil
            try await applyFocusPause(previous)
        }
    }

    private func applyFocusTranslation(_ enabled: Bool) async throws {
        let patch = menu.translationPatch(enabled)
        try await windowModel.coordinator.write(optimistic: patch) { _ in
            try await self.client.patchSettings(patch)
        }
    }

    private func applyFocusPause(_ paused: Bool) async throws {
        _ = try await client.setPostProcessPaused(paused)
        windowModel.statusGate.invalidate()
        windowModel.status?.postProcessPaused = paused
        menu.invalidateContext()
    }

    private func notifyHermesApproval(approvalId: String, summary: String?) {
        let summary = summary ?? ""
        if let match = windowModel.voice.uiState.pendingApprovals.first(where: { $0.approvalId == approvalId }) {
            notifications.notifyHermesApproval(
                taskId: match.taskId,
                approvalId: approvalId,
                summary: summary.isEmpty ? match.summary : summary
            )
        } else {
            Task { [weak self] in
                guard let self else { return }
                await self.windowModel.voice.refresh(client: self.client)
                guard let match = self.windowModel.voice.uiState.pendingApprovals.first(where: { $0.approvalId == approvalId }) else {
                    return
                }
                self.notifications.notifyHermesApproval(
                    taskId: match.taskId,
                    approvalId: approvalId,
                    summary: summary.isEmpty ? match.summary : summary
                )
            }
        }
    }

    func importAudioFiles(_ paths: [String]) {
        guard !paths.isEmpty else { return }
        guard hud.connected else {
            pendingAudioImportPaths.append(contentsOf: paths)
            return
        }
        mainWindow.open(section: .history)
        Task { [weak self] in
            guard let self else { return }
            do {
                let result = try await self.client.importHistoryPaths(paths)
                if result.queued == 0 && result.failures.isEmpty {
                    self.windowModel.lastError = "No audio or video files found."
                } else if let failure = result.failures.first {
                    self.windowModel.lastError = failure.error
                } else {
                    self.windowModel.lastError = nil
                }
                await self.windowModel.refreshHistory(client: self.client)
            } catch {
                self.windowModel.lastError = MainWindowModel.errorMessage(error)
            }
        }
    }

    private func connected() {
        hud.setConnected(true)
        windowModel.invalidateSession()
        menu.invalidate()
        menu.invalidateContext()
        windowModel.connected = true
        windowModel.voice.resync(client: client, visible: windowModel.visibleSection == .voiceMode)
        Task { [weak self] in
            guard let self else { return }
            await self.windowModel.refreshSettings(client: self.client)
            self.syncLanguage()
            if self.windowModel.settings == nil { self.updateMenuBar(settings: nil) }
            if !self.presentedLaunch {
                self.presentedLaunch = true
                await self.windowModel.evaluateOnboardingPresentation(client: self.client)
                if !self.mainWindow.isOpen, self.options.showWindow(
                    settings: self.windowModel.settings,
                    needsOnboarding: self.windowModel.showPermissionsOnboarding
                ) {
                    self.mainWindow.open(section: self.windowModel.selectedSection)
                }
            }
            if self.menu.fetchesEnabled {
                await self.menu.refresh(client: self.client)
                self.syncLastTranscriptFromRecents()
            } else if !self.pendingDeepLinks.isEmpty {
                try? await self.windowModel.loadStatus(client: self.client)
            }
            let pendingLinks = self.pendingDeepLinks
            self.pendingDeepLinks.removeAll()
            for link in pendingLinks { self.handle(deepLink: link) }
            let pendingImports = self.pendingAudioImportPaths
            self.pendingAudioImportPaths.removeAll()
            if !pendingImports.isEmpty { self.importAudioFiles(pendingImports) }
        }
    }

    func start() {
        NSApp.setActivationPolicy(.accessory)
        let controller = mainWindow
        let panel = NotchPanelController(
            state: hud,
            client: client,
            onOpenWindow: { [weak controller] target in
                controller?.open(target: target)
            }
        )
        self.panel = panel
        windowModel.onSettingsChanged = { [weak self] settings in
            self?.mainMenu.install()
            self?.updateMenuBar(settings: settings)
            self?.syncLanguage()
        }
        installSignals()
        HandyIntentBridge.shared.runtime = self
        syncLanguage()
        notifications.install()
        applyStatusAppearance()
        observeStatusAppearance()

        hud.onLayoutChange = { [weak panel, weak hud] in
            guard let panel, let hud else { return }
            panel.sync(state: hud)
        }
        hud.onCorrectionSuggestionExpired = { [weak client] id in
            guard let client else { return }
            Task { _ = try? await client.dismissPassiveCorrection(id: id) }
        }

        let hud = self.hud
        let menu = self.menu
        let client = self.client
        let windowModel = self.windowModel
        let windowRouter = self.windowRouter
        let levels = AsyncStream<MicLevel>.makeStream(bufferingPolicy: .bufferingNewest(1))
        meterTask = Task { [weak hud, stream = levels.stream] in
            for await level in stream {
                guard let hud else { return }
                if hud.connected { hud.apply(micLevel: level) }
            }
        }
        let events = AsyncStream<UiClientEvent>.makeStream()
        envelopeTask = Task { [weak self, weak hud, weak menu, weak client, weak windowModel, weak windowRouter, stream = events.stream] in
            for await event in stream {
                switch event {
                case .connected:
                    self?.connected()
                    continue
                case .disconnected:
                    hud?.setConnected(false)
                    windowModel?.connected = false
                    continue
                case .envelope(let envelope):
                let resync = hud?.instanceId == envelope.instanceId
                    && envelope.revision > (hud?.lastRevision ?? 0) &+ 1
                guard hud?.apply(envelope: envelope) == true else { continue }
                switch envelope.event {
                case .snapshot(let snapshot):
                    _ = windowRouter?.handlePending(in: snapshot)
                    if snapshot.hermesPendingCount > 0,
                       let approvalId = snapshot.hermesApprovalId,
                       !approvalId.isEmpty {
                        self?.notifyHermesApproval(approvalId: approvalId, summary: nil)
                    }
                    if resync, let client, let windowModel {
                        windowModel.invalidateSession()
                        menu?.invalidate()
                        menu?.invalidateContext()
                        windowModel.voice.resync(client: client, visible: windowModel.visibleSection == .voiceMode)
                        Task {
                            await windowModel.refreshSettings(client: client)
                            if let section = windowModel.visibleSection {
                                await windowModel.refresh(for: section, client: client)
                            }
                            if menu?.visible == true { await menu?.refresh(client: client) }
                        }
                    }
                case .voiceUiChanged, .ttsState:
                    if let client, let windowModel {
                        windowModel.voice.receiveChange(client: client, visible: windowModel.visibleSection == .voiceMode)
                    }
                case .voiceDraft(let id, let text):
                    windowModel?.voice.receiveDraft(id: id, text: text)
                case .noticesChanged:
                    windowModel?.noticeRevision = envelope.revision
                case .modelStateChanged:
                    if let client, windowModel?.windowVisible == true || menu?.visible == true {
                        Task { await windowModel?.refreshModelStatus(client: client) }
                    } else {
                        windowModel?.statusGate.invalidate()
                        menu?.invalidateContext()
                    }
                case .openWindow(let id, let target):
                    _ = windowRouter?.handle(WindowRequest(id: id, target: target))
                case .historyChanged(let id, let deleted):
                    if let client, let windowModel {
                        windowModel.historyChanged(id: id, deleted: deleted, client: client)
                    }
                    if let menu, menu.fetchesEnabled, let client {
                        if menu.visible {
                            Task { [weak self] in
                                await menu.refreshHistory(client: client)
                                self?.syncLastTranscriptFromRecents()
                            }
                        } else {
                            menu.invalidate()
                        }
                    }
                    if deleted.isEmpty,
                       let id,
                       let client,
                       let windowModel,
                       windowModel.windowVisible == false {
                        self?.notifyBackgroundTranscription(entryId: id, client: client, windowModel: windowModel)
                    }
                case .hermesApproval(let pendingCount, let approvalId, let summaryText):
                    guard pendingCount > 0,
                          let approvalId,
                          !approvalId.isEmpty else { break }
                    self?.notifyHermesApproval(approvalId: approvalId, summary: summaryText)
                case .finalText(let text, _):
                    if !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        self?.lastTranscript = text
                    }
                    if menu?.visible == false { menu?.invalidate() }
                case .modelDownloadProgress(let modelId, let progress, let status):
                    if let windowModel {
                        windowModel.applyModelDownloadProgress(
                            modelId: modelId,
                            progress: progress,
                            status: status
                        )
                        if status != "downloading" { windowModel.catalogGate.invalidate() }
                        if status != "downloading", windowModel.windowVisible || menu?.visible == true, let client {
                            Task {
                                try? await Task.sleep(nanoseconds: 700_000_000)
                                await windowModel.refreshModels(client: client)
                            }
                        }
                    }
                default:
                    break
                }
                }
            }
        }
        Task { [weak client, weak menu, weak windowModel] in
            guard let client else { return }
            await client.start(
                handlers: ControlApiClient.Handlers(
                    onConnected: { [continuation = events.continuation] in
                        continuation.yield(.connected)
                    },
                    onDisconnected: { [continuation = events.continuation] in
                        continuation.yield(.disconnected)
                    },
                    onEnvelope: { [continuation = events.continuation] envelope in
                        continuation.yield(.envelope(envelope))
                    },
                    onMicLevel: { [continuation = levels.continuation] level in
                        continuation.yield(level)
                    },
                    onSettingsChanged: { [weak menu, weak client, weak windowModel] in
                        Task { @MainActor in
                            windowModel?.invalidateSettingsPages()
                            if let client { await windowModel?.refreshSettings(client: client) }
                            if let menu, menu.fetchesEnabled, let client {
                                menu.invalidateContext()
                                if menu.visible { await menu.refresh(client: client) }
                            }
                        }
                    }
                )
            )
        }
    }

    func shutdown() {
        if HandyIntentBridge.shared.runtime === self { HandyIntentBridge.shared.runtime = nil }
        hud.onLayoutChange = nil
        hud.onCorrectionSuggestionExpired = nil
        meterTask?.cancel()
        meterTask = nil
        envelopeTask?.cancel()
        envelopeTask = nil
        panel?.shutdown()
        mainWindow.shutdown()
        Task { await client.stop() }
        for source in signalSources {
            source.cancel()
        }
        signalSources.removeAll()
    }

    private func installSignals() {
        for signalNumber in [SIGTERM, SIGINT] {
            signal(signalNumber, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: signalNumber, queue: .main)
            source.setEventHandler {
                (NSApp.delegate as? HandyAppDelegate)?.finish(status: 0)
            }
            source.resume()
            signalSources.append(source)
        }
    }
}

@MainActor
final class HandyAppDelegate: NSObject, NSApplicationDelegate {
    let runtime: AppRuntime

    private let engine: Process
    private let servicesProvider = HandyServicesProvider()

    init(engine: Process, options: LaunchOptions) {
        self.engine = engine
        runtime = AppRuntime(options: options, enginePID: engine.processIdentifier)
        super.init()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        runtime.mainWindow.open(section: runtime.windowModel.selectedSection)
        return false
    }

    func application(_ application: NSApplication, open urls: [URL]) {
        var audioPaths: [String] = []
        for url in urls {
            if url.scheme?.lowercased() == "handy" {
                if let link = HandyDeepLink.parse(url) {
                    runtime.handle(deepLink: link, fromExternalURL: true)
                }
            } else if url.isFileURL {
                audioPaths.append(contentsOf: HandyAudioDrop.filterSupportedAudioPaths([url]))
            }
        }
        if !audioPaths.isEmpty { runtime.importAudioFiles(audioPaths) }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        servicesProvider.runtime = runtime
        NSApp.servicesProvider = servicesProvider
        NSUpdateDynamicServices()
        runtime.windowModel.about.startUpdater()
        runtime.mainMenu.install()
        runtime.start()
    }

    private func shutdown() {
        runtime.shutdown()
        if engine.isRunning { engine.terminate() }
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard runtime.windowModel.navigationLocked else { return .terminateNow }
        runtime.mainWindow.explainPendingRecording()
        return .terminateCancel
    }

    func applicationWillTerminate(_ notification: Notification) {
        shutdown()
    }

    // A presented onboarding sheet can veto AppKit's normal Quit request.
    // A stopped engine or an external shutdown cannot leave a disconnected UI.
    func finish(status: Int32) -> Never {
        shutdown()
        exit(status)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }
}

#if !HANDY_PREVIEW
@main
#endif
enum HandyUIEntryPoint {
    @MainActor
    static func main() {
        run(LaunchOptions.parse())
    }

    @MainActor
    private static func run(_ options: LaunchOptions) {
        guard let engineURL = Bundle.main.executableURL?.deletingLastPathComponent()
            .appendingPathComponent("handy-engine")
        else {
            FileHandle.standardError.write(Data("Cannot locate handy-engine beside HandyUI\n".utf8))
            exit(1)
        }
        if options.execEngine {
            let argvStrings = [engineURL.path] + options.engineArguments
            let cArgs = argvStrings.map { strdup($0) } + [nil]
            execv(engineURL.path, cArgs)
            let message = String(cString: strerror(errno))
            for ptr in cArgs { free(ptr) }
            FileHandle.standardError.write(Data("Cannot exec handy-engine: \(message)\n".utf8))
            exit(1)
        }
        let engine = Process()
        engine.executableURL = engineURL
        engine.arguments = options.engineArguments
        var environment = ProcessInfo.processInfo.environment
        environment["HANDY_PARENT_PID"] = String(getpid())
        engine.environment = environment
        if !options.headless {
            engine.terminationHandler = { process in
                let status = process.terminationStatus
                Task { @MainActor in
                    if status != 0 {
                        FileHandle.standardError.write(Data("handy-engine exited with status \(status)\n".utf8))
                    }
                    (NSApp.delegate as? HandyAppDelegate)?.finish(status: status)
                    exit(status)
                }
            }
        }
        do {
            try engine.run()
        } catch {
            FileHandle.standardError.write(Data("Cannot launch handy-engine: \(error.localizedDescription)\n".utf8))
            exit(1)
        }
        if options.headless {
            engine.waitUntilExit()
            exit(engine.terminationStatus)
        }

        let application = NSApplication.shared
        let delegate = HandyAppDelegate(engine: engine, options: options)
        application.delegate = delegate
        withExtendedLifetime(delegate) { application.run() }
    }
}
