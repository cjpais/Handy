import AppKit
import Darwin
import SwiftUI

struct LaunchOptions: Equatable, Sendable {
    var showMenuBar: Bool
    var readyFile: String?
    var uiDiscovery: String?
    var snapshotDirectory: String? = nil

    static func parse(_ arguments: [String] = CommandLine.arguments) -> LaunchOptions {
        var showMenuBar = true
        var readyFile: String?
        var uiDiscovery: String?
        var snapshotDirectory: String?
        var index = 1
        while index < arguments.count {
            let arg = arguments[index]
            if arg == "--render-snapshots" {
                index += 1
                snapshotDirectory = index < arguments.count ? arguments[index] : ""
            } else if arg.hasPrefix("--render-snapshots=") {
                snapshotDirectory = String(arg.dropFirst("--render-snapshots=".count))
            } else if arg == "--no-menubar" {
                showMenuBar = false
            } else if arg == "--ready-file" {
                index += 1
                if index < arguments.count {
                    readyFile = arguments[index]
                }
            } else if arg.hasPrefix("--ready-file=") {
                readyFile = String(arg.dropFirst("--ready-file=".count))
            } else if arg == "--ui-discovery" {
                index += 1
                if index < arguments.count {
                    let value = arguments[index]
                    uiDiscovery = value.isEmpty ? nil : value
                }
            } else if arg.hasPrefix("--ui-discovery=") {
                let value = String(arg.dropFirst("--ui-discovery=".count))
                uiDiscovery = value.isEmpty ? nil : value
            }
            index += 1
        }
        return LaunchOptions(showMenuBar: showMenuBar, readyFile: readyFile, uiDiscovery: uiDiscovery,
                             snapshotDirectory: snapshotDirectory)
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
    private var signalSources: [DispatchSourceSignal] = []

    init(options: LaunchOptions = .parse()) {
        self.options = options
        let windowModel = MainWindowModel(hud: hud)
        menu = MenuBarModel(window: windowModel)
        let client = ControlApiClient(readyFile: options.readyFile, discoveryOverride: options.uiDiscovery)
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

    func openWindow(target: String) {
        mainWindow.open(target: target)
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
        menu.fetchesEnabled = options.showMenuBar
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
        let showMenuBar = options.showMenuBar
        Task { [weak hud, weak menu, weak client, weak windowModel, weak windowRouter] in
            guard let client else { return }
            await client.start(
                handlers: ControlApiClient.Handlers(
                    onConnected: { [weak hud, weak menu, weak client, weak windowModel] in
                        Task { @MainActor in
                            hud?.setConnected(true)
                            windowModel?.connected = true
                            if let client { await windowModel?.refreshSettings(client: client) }
                            if showMenuBar, let client {
                                _ = try? await client.menubarReady(true)
                            }
                            if showMenuBar, let menu, let client {
                                await menu.refresh(client: client)
                            }
                        }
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
                                if showMenuBar, let menu, let client {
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
                            if showMenuBar, let menu, let client {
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
                NSApp.terminate(nil)
            }
            source.resume()
            signalSources.append(source)
        }
    }
}

@MainActor
final class HandyAppDelegate: NSObject, NSApplicationDelegate {
    let runtime: AppRuntime

    override init() {
        runtime = AppRuntime()
        super.init()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        runtime.start()
    }

    func applicationWillTerminate(_ notification: Notification) {
        runtime.shutdown()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }
}

@main
enum HandyUIEntryPoint {
    @MainActor
    static func main() {
        guard let directory = LaunchOptions.parse().snapshotDirectory else {
            HandyUIApp.main()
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
}

struct HandyUIApp: App {
    @NSApplicationDelegateAdaptor(HandyAppDelegate.self) private var delegate

    var body: some Scene {
        MenuBarExtra("Handy", systemImage: "waveform", isInserted: menuBarInserted) {
            MenuBarView(
                hud: delegate.runtime.hud,
                menu: delegate.runtime.menu,
                client: delegate.runtime.client,
                onOpenWindow: { target in
                    delegate.runtime.openWindow(target: target)
                }
            )
        }
        .menuBarExtraStyle(.window)
    }

    private var menuBarInserted: Binding<Bool> {
        Binding(
            get: { delegate.runtime.options.showMenuBar },
            set: { _ in }
        )
    }
}
