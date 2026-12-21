import AppKit
import Darwin
import SwiftUI

struct LaunchOptions: Equatable, Sendable {
    var showMenuBar: Bool
    var readyFile: String?

    static func parse(_ arguments: [String] = CommandLine.arguments) -> LaunchOptions {
        var showMenuBar = true
        var readyFile: String?
        var index = 1
        while index < arguments.count {
            let arg = arguments[index]
            if arg == "--no-menubar" {
                showMenuBar = false
            } else if arg == "--ready-file" {
                index += 1
                if index < arguments.count {
                    readyFile = arguments[index]
                }
            } else if arg.hasPrefix("--ready-file=") {
                readyFile = String(arg.dropFirst("--ready-file=".count))
            }
            index += 1
        }
        return LaunchOptions(showMenuBar: showMenuBar, readyFile: readyFile)
    }
}

@MainActor
final class AppRuntime {
    let options: LaunchOptions
    let hud = HudState()
    let menu = MenuBarModel()
    let client: ControlApiClient
    var panel: NotchPanelController?
    private var signalSources: [DispatchSourceSignal] = []

    init(options: LaunchOptions = .parse()) {
        self.options = options
        self.client = ControlApiClient(readyFile: options.readyFile)
    }

    func start() {
        NSApp.setActivationPolicy(.accessory)
        let panel = NotchPanelController(state: hud, client: client)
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
        let showMenuBar = options.showMenuBar
        Task { [weak hud, weak menu, weak client] in
            guard let client else { return }
            await client.start(
                handlers: ControlApiClient.Handlers(
                    onConnected: { [weak hud, weak menu, weak client] in
                        Task { @MainActor in
                            hud?.setConnected(true)
                            if let client, let settings = try? await client.getSettings() {
                                hud?.apply(settings: settings)
                                menu?.settings = settings
                            }
                            if showMenuBar, let menu, let client {
                                await menu.refresh(client: client)
                            }
                        }
                    },
                    onDisconnected: { [weak hud] in
                        Task { @MainActor in
                            hud?.setConnected(false)
                        }
                    },
                    onEnvelope: { [weak hud, weak menu, weak client] envelope in
                        Task { @MainActor in
                            hud?.apply(envelope: envelope)
                            if case .finalText = envelope.event, showMenuBar, let menu, let client {
                                menu.invalidate()
                                try? await Task.sleep(nanoseconds: 400_000_000)
                                await menu.refresh(client: client)
                            }
                        }
                    },
                    onMicLevel: { [weak hud] level in
                        Task { @MainActor in
                            hud?.apply(micLevel: level)
                        }
                    },
                    onSettingsChanged: { [weak hud, weak menu, weak client] in
                        Task { @MainActor in
                            if let client, let settings = try? await client.getSettings() {
                                hud?.apply(settings: settings)
                                menu?.settings = settings
                            }
                            if showMenuBar, let menu, let client {
                                menu.invalidate()
                                await menu.refresh(client: client)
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
struct HandyUIApp: App {
    @NSApplicationDelegateAdaptor(HandyAppDelegate.self) private var delegate

    var body: some Scene {
        MenuBarExtra("Handy", systemImage: "waveform", isInserted: menuBarInserted) {
            MenuBarView(
                hud: delegate.runtime.hud,
                menu: delegate.runtime.menu,
                client: delegate.runtime.client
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
