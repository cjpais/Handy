import AppKit
import SwiftUI

/// Owns the native SwiftUI settings window.
/// Keep a Dock icon when there is no menu bar item to reopen the window.
@MainActor
final class MainWindowController: NSObject, NSWindowDelegate {
    static let initialSize = NSSize(width: 960, height: 700)
    static let minimumSize = NSSize(width: 820, height: 520)
    static let frameAutosaveName = "HandyMainWindow"

    let model: MainWindowModel
    let client: ControlApiClient
    private var window: NSWindow?
    private var hostingView: NSHostingView<MainWindowView>?
    private(set) var isOpen = false
    var hasMenuBar = false

    init(model: MainWindowModel, client: ControlApiClient) {
        self.model = model
        self.client = client
        super.init()
    }

    /// Open/focus the main window on the section matching a backend target.
    func open(target: String) {
        if window == nil {
            window = makeWindow()
        }
        model.applyWindowTarget(target)
        presentWindow()
    }

    func open(section: MainWindowSection) {
        if window == nil {
            window = makeWindow()
        }
        model.selectedSection = section
        presentWindow()
    }

    private func presentWindow() {
        NSApp.setActivationPolicy(.regular)
        if window?.isMiniaturized == true { window?.deminiaturize(nil) }
        window?.makeKeyAndOrderFront(nil)
        // Avoid focusing the sidebar toggle on launch. Preserve focus on reopen.
        if !isOpen { window?.makeFirstResponder(nil) }
        model.windowVisible = true
        NSApp.activate()
        isOpen = true
    }

    func close() {
        window?.performClose(nil)
    }

    func shutdown() {
        model.windowVisible = false
        model.stopPlayback()
        model.meetings.releaseCapture()
        window?.delegate = nil
        window?.orderOut(nil)
        window?.close()
        window = nil
        hostingView = nil
        isOpen = false
    }

    private func makeWindow() -> NSWindow {
        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: Self.initialSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false
        )
        window.isOpaque = false
        window.backgroundColor = .clear
        window.title = "Handy"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isReleasedWhenClosed = false
        window.isMovableByWindowBackground = false
        window.tabbingMode = .disallowed
        window.minSize = Self.minimumSize
        window.delegate = self

        let hosting = NSHostingView(rootView: MainWindowView(model: model, client: client))
        // The window owns its min/initial size; don't remeasure every section for AppKit.
        hosting.sizingOptions = []
        hosting.frame = NSRect(origin: .zero, size: Self.initialSize)
        hosting.autoresizingMask = [.width, .height]
        window.contentView = hosting
        hostingView = hosting
        window.setContentSize(Self.initialSize)
        _ = window.setFrameAutosaveName(Self.frameAutosaveName)
        if !window.setFrameUsingName(Self.frameAutosaveName) {
            window.center()
        }
        return window
    }

    // MARK: - NSWindowDelegate

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard model.navigationLocked else { return true }
        explainPendingRecording()
        return false
    }

    func explainPendingRecording() {
        model.meetings.error = "Save or discard the meeting recording before closing Handy."
        window?.makeKeyAndOrderFront(nil)
    }

    func windowWillClose(_ notification: Notification) {
        model.windowVisible = false
        model.historyCommand = nil
        isOpen = false
        model.stopPlayback()
        Task { [model, client] in
            await model.cancelShortcutRecording(client: client)
        }
        // Drop the SwiftUI hierarchy so every view `.task` / poll loop cancels
        // immediately. `open(...)` recreates the window on the next request.
        window?.contentView = nil
        hostingView = nil
        window?.delegate = nil
        window = nil
        NSApp.setActivationPolicy(hasMenuBar ? .accessory : .regular)
    }

    func windowDidChangeOcclusionState(_ notification: Notification) {
        model.windowVisible = window?.occlusionState.contains(.visible) == true
    }

    func windowDidBecomeKey(_ notification: Notification) {
        isOpen = true
    }
}
