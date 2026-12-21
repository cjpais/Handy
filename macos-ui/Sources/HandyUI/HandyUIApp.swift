import AppKit
import Darwin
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
    let windowRouter: WindowRequestRouter
    var panel: NotchPanelController?
    private var statusItem: NSStatusItem?
    private let popover = NSPopover()
    private var presentedLaunch = false
    private var signalSources: [DispatchSourceSignal] = []
    private var meterTask: Task<Void, Never>?
    private var envelopeTask: Task<Void, Never>?

    init(options: LaunchOptions, enginePID: Int32) {
        self.options = options
        let windowModel = MainWindowModel(hud: hud)
        menu = MenuBarModel(window: windowModel)
        let client = ControlApiClient(enginePID: enginePID)
        let mainWindow = MainWindowController(model: windowModel, client: client)
        self.windowModel = windowModel
        self.client = client
        self.mainWindow = mainWindow
        self.windowRouter = WindowRequestRouter(
            open: { [weak mainWindow] target in
                mainWindow?.open(target: target)
            },
            ack: { [client] id in
                _ = try? await client.ackWindow(id: id)
            }
        )
    }

    private func updateMenuBar(settings: SettingsPayload?) {
        let enabled = options.showMenuBar(settings: settings)
        guard statusItem == nil || !enabled else { return }
        mainWindow.hasMenuBar = enabled
        menu.fetchesEnabled = enabled
        if !mainWindow.isOpen { NSApp.setActivationPolicy(enabled ? .accessory : .regular) }
        if enabled, statusItem == nil {
            let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.squareLength)
            item.button?.image = NSImage(systemSymbolName: "waveform", accessibilityDescription: "Handy")
            item.button?.target = self
            item.button?.action = #selector(toggleMenu)
            statusItem = item
        } else if !enabled, let statusItem {
            popover.performClose(nil)
            NSStatusBar.system.removeStatusItem(statusItem)
            self.statusItem = nil
        }
    }

    @objc private func toggleMenu() {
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
            if self.menu.fetchesEnabled { await self.menu.refresh(client: self.client) }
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
        windowModel.onSettingsChanged = { [weak self] settings in self?.updateMenuBar(settings: settings) }
        installSignals()

        hud.onLayoutChange = { [weak panel, weak hud] in
            guard let panel, let hud else { return }
            panel.sync(state: hud)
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
                            Task { await menu.refreshHistory(client: client) }
                        } else {
                            menu.invalidate()
                        }
                    }
                case .finalText:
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
        hud.onLayoutChange = nil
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

    init(engine: Process, options: LaunchOptions) {
        self.engine = engine
        runtime = AppRuntime(options: options, enginePID: engine.processIdentifier)
        super.init()
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        runtime.mainWindow.open(section: runtime.windowModel.selectedSection)
        return false
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        installMenus()
        runtime.start()
    }

    @objc private func openSettings() {
        runtime.mainWindow.open(section: .general)
    }

    private func installMenus() {
        let bar = NSMenu()
        let app = NSMenu(title: "Handy")
        let t = runtime.windowModel.appearance.strings
        bar.addItem(withTitle: app.title, action: nil, keyEquivalent: "").submenu = app
        app.addItem(withTitle: t("Settings") + "…", action: #selector(openSettings), keyEquivalent: ",").target = self
        app.addItem(withTitle: t("Close Window"), action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        app.addItem(.separator())
        app.addItem(withTitle: t("Quit Handy"), action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")

        let edit = NSMenu(title: t("Edit"))
        bar.addItem(withTitle: edit.title, action: nil, keyEquivalent: "").submenu = edit
        edit.addItem(withTitle: t("Undo"), action: Selector(("undo:")), keyEquivalent: "z")
        edit.addItem(withTitle: t("Redo"), action: Selector(("redo:")), keyEquivalent: "Z")
        edit.addItem(.separator())
        edit.addItem(withTitle: t("Cut"), action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        edit.addItem(withTitle: t("Copy"), action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        edit.addItem(withTitle: t("Paste"), action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        edit.addItem(withTitle: t("Select All"), action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        NSApp.mainMenu = bar
    }

    private func shutdown() {
        runtime.shutdown()
        if engine.isRunning { engine.terminate() }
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

@main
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
