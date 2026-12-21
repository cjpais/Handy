import AppKit
import Darwin
import SwiftUI

struct LaunchOptions: Equatable, Sendable {
    var engineArguments: [String] = []
    var snapshotDirectory: String?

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
        var index = 1
        while index < arguments.count {
            let arg = arguments[index]
            if arg == "--render-snapshots" {
                index += 1
                options.snapshotDirectory = index < arguments.count ? arguments[index] : ""
            } else if arg.hasPrefix("--render-snapshots=") {
                options.snapshotDirectory = String(arg.dropFirst("--render-snapshots=".count))
            } else if !arg.hasPrefix("-psn_") {
                options.engineArguments.append(arg)
            }
            index += 1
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
        let view = MenuBarView(hud: hud, menu: menu, client: client) { [weak self] target in
            self?.popover.performClose(nil)
            self?.mainWindow.open(target: target)
        }
        popover.behavior = .transient
        popover.contentViewController = NSHostingController(rootView: view)
        popover.show(relativeTo: button.bounds, of: button, preferredEdge: .minY)
    }

    private func connected() async {
        hud.setConnected(true)
        windowModel.connected = true
        await windowModel.refreshSettings(client: client)
        if windowModel.settings == nil { updateMenuBar(settings: nil) }
        if !presentedLaunch {
            presentedLaunch = true
            await windowModel.evaluateOnboardingPresentation(client: client)
            if !mainWindow.isOpen, options.showWindow(
                settings: windowModel.settings, needsOnboarding: windowModel.showPermissionsOnboarding
            ) {
                mainWindow.open(section: windowModel.selectedSection)
            }
        }
        if menu.fetchesEnabled { await menu.refresh(client: client) }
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
        Task { [weak self, weak hud, weak menu, weak client, weak windowModel, weak windowRouter] in
            guard let client else { return }
            await client.start(
                handlers: ControlApiClient.Handlers(
                    onConnected: { [weak self] in
                        Task { @MainActor in await self?.connected() }
                    },
                    onDisconnected: { [weak hud, weak windowModel] in
                        Task { @MainActor in
                            hud?.setConnected(false)
                            windowModel?.connected = false
                        }
                    },
                    onEnvelope: { [weak hud, weak menu, weak client, weak windowModel, weak windowRouter] envelope in
                        Task { @MainActor in
                            let resync = hud?.instanceId == envelope.instanceId
                                && envelope.revision > (hud?.lastRevision ?? 0) &+ 1
                            guard hud?.apply(envelope: envelope) == true else { return }
                            switch envelope.event {
                            case .snapshot(let snapshot):
                                _ = windowRouter?.handlePending(in: snapshot)
                                if resync, let client, let windowModel, windowModel.windowVisible {
                                    windowModel.voice.receiveChange(client: client, visible: windowModel.visibleSection == .voiceMode)
                                    await windowModel.refreshModelStatus(client: client)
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
                                menu?.invalidate()
                                if let client, windowModel?.windowVisible == true || menu?.visible == true {
                                    await windowModel?.refreshModelStatus(client: client)
                                }
                            case .openWindow(let id, let target):
                                _ = windowRouter?.handle(WindowRequest(id: id, target: target))
                            case .historyChanged:
                                if let client, let windowModel, windowModel.visibleSection == .history {
                                    Task { await windowModel.refreshHistory(client: client) }
                                }
                                if let menu, menu.fetchesEnabled, let client {
                                    if menu.visible { await menu.refreshHistory(client: client) }
                                    else { menu.invalidate() }
                                }
                            case .finalText:
                                menu?.invalidate()
                            case .modelDownloadProgress(let modelId, let progress, let status):
                                if let windowModel {
                                    windowModel.applyModelDownloadProgress(
                                        modelId: modelId,
                                        progress: progress,
                                        status: status
                                    )
                                    if status != "downloading", windowModel.windowVisible, let client {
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
                    },
                    onMicLevel: { [weak hud] level in
                        Task { @MainActor in
                            hud?.apply(micLevel: level)
                        }
                    },
                    onSettingsChanged: { [weak menu, weak client, weak windowModel] in
                        Task { @MainActor in
                            if let client { await windowModel?.refreshSettings(client: client) }
                            if let menu, menu.fetchesEnabled, let client {
                                menu.invalidate()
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
        let options = LaunchOptions.parse()
        guard let directory = options.snapshotDirectory else {
            run(options)
            return
        }
        guard !directory.isEmpty, !directory.hasPrefix("--") else {
            FileHandle.standardError.write(Data("Usage: HandyUI --render-snapshots <output-dir>\n".utf8))
            exit(2)
        }
        do {
            try SnapshotRenderer.render(to: URL(fileURLWithPath: directory, isDirectory: true))
        } catch {
            FileHandle.standardError.write(Data("Snapshot rendering failed: \(error.localizedDescription)\n".utf8))
            exit(1)
        }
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
