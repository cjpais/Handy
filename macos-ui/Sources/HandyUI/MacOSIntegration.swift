import AppIntents
import AppKit
import Foundation
import Observation

/// Deep links opened through the `handy://` URL scheme.
enum HandyDeepLink: Equatable, Sendable {
    case openSection(MainWindowSection)
    case toggleDictation
    case toggleTranslation
    case togglePostProcessPause
    case copyLastTranscript

    static func parse(_ url: URL) -> HandyDeepLink? {
        guard url.scheme?.lowercased() == "handy",
              let components = URLComponents(url: url, resolvingAgainstBaseURL: false)
        else { return nil }

        let host = components.host?.lowercased() ?? ""
        let path = components.path
            .trimmingCharacters(in: CharacterSet(charactersIn: "/"))
            .lowercased()
        let route = host.isEmpty ? path : host
        switch route {
        case "history": return .openSection(.history)
        case "meetings": return .openSection(.meetings)
        case "models": return .openSection(.models)
        case "voice", "voice-mode": return .openSection(.voiceMode)
        case "settings", "general": return .openSection(.general)
        case "post-processing": return .openSection(.postProcessing)
        case "automation": return .openSection(.automation)
        case "advanced": return .openSection(.advanced)
        case "debug": return .openSection(.debug)
        case "about": return .openSection(.about)
        case "transcribe", "dictate": return .toggleDictation
        case "toggle-translation": return .toggleTranslation
        case "toggle-pause": return .togglePostProcessPause
        case "copy-last": return .copyLastTranscript
        default: return nil
        }
    }
}

/// Audio files accepted from Finder drops and `handy://` document opens.
enum HandyAudioDrop {
    static let supportedExtensions: Set<String> = [
        "wav", "m4a", "mp3", "ogg", "opus", "flac", "aac", "aiff", "aif", "mp4", "webm", "caf",
    ]

    static func filterSupportedAudioPaths(_ urls: [URL]) -> [String] {
        var seen = Set<String>()
        var paths: [String] = []
        for url in urls where url.isFileURL {
            guard supportedExtensions.contains(url.pathExtension.lowercased()) else { continue }
            let path = url.standardizedFileURL.path
            if seen.insert(path).inserted { paths.append(path) }
        }
        return paths
    }
}

/// Overlay on the status item button that accepts audio file drops and
/// forwards clicks to the runtime.
@MainActor
final class StatusItemDropView: NSView {
    weak var button: NSStatusBarButton?
    var onDrop: (@MainActor ([String]) -> Void)?
    var onLeftClick: (@MainActor () -> Void)?
    var onRightClick: (@MainActor () -> Void)?

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        registerForDraggedTypes([.fileURL])
    }

    required init?(coder: NSCoder) {
        super.init(coder: coder)
        registerForDraggedTypes([.fileURL])
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool {
        true
    }

    override func mouseDown(with event: NSEvent) {
        onLeftClick?()
    }

    override func rightMouseDown(with event: NSEvent) {
        onRightClick?()
    }

    private func audioPaths(from info: NSDraggingInfo) -> [String] {
        let objects = info.draggingPasteboard.readObjects(
            forClasses: [NSURL.self],
            options: [.urlReadingFileURLsOnly: true]
        ) as? [NSURL] ?? []
        return HandyAudioDrop.filterSupportedAudioPaths(objects.map { $0 as URL })
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard !audioPaths(from: sender).isEmpty else { return [] }
        button?.highlight(true)
        return .copy
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        audioPaths(from: sender).isEmpty ? [] : .copy
    }

    override func draggingExited(_ sender: NSDraggingInfo?) {
        button?.highlight(false)
    }

    override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool {
        !audioPaths(from: sender).isEmpty
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        let paths = audioPaths(from: sender)
        button?.highlight(false)
        guard !paths.isEmpty else { return false }
        onDrop?(paths)
        return true
    }
}

@MainActor
enum HandyHaptics {
    static func dictationStarted() {
        NSHapticFeedbackManager.defaultPerformer.perform(.alignment, performanceTime: .now)
    }

    static func dictationCompleted() {
        NSHapticFeedbackManager.defaultPerformer.perform(.alignment, performanceTime: .now)
    }
}

enum HandyStatusIcon {
    static func symbolName(paused: Bool, recording: Bool) -> String {
        if recording { return "waveform.circle.fill" }
        return paused ? "waveform.slash" : "waveform"
    }
}

/// Builds the native right-click menu for the status item.
@MainActor
final class HandyStatusMenu {
    struct State {
        var dictationActive: Bool
        var paused: Bool
        var translationEnabled: Bool
        var hasRecentTranscript: Bool
    }

    struct Actions {
        var toggleDictation: @MainActor () -> Void
        var togglePause: @MainActor () -> Void
        var toggleTranslation: @MainActor () -> Void
        var copyLast: @MainActor () -> Void
        var openHandy: @MainActor () -> Void
        var openHistory: @MainActor () -> Void
        var openVoiceStudio: @MainActor () -> Void
        var quit: @MainActor () -> Void
    }

    @MainActor
    private final class ItemTarget: NSObject {
        private let handler: @MainActor () -> Void

        init(handler: @escaping @MainActor () -> Void) {
            self.handler = handler
        }

        @objc func invoke() {
            handler()
        }
    }

    static func makeMenu(t: L10n, state: State, actions: Actions) -> NSMenu {
        let menu = NSMenu()
        menu.autoenablesItems = false

        func add(_ title: String, enabled: Bool = true, handler: @escaping @MainActor () -> Void) {
            let item = NSMenuItem(title: title, action: #selector(ItemTarget.invoke), keyEquivalent: "")
            let target = ItemTarget(handler: handler)
            item.target = target
            item.representedObject = target
            item.isEnabled = enabled
            menu.addItem(item)
        }

        add(t(state.dictationActive ? "Stop Dictation" : "Start Dictation"), handler: actions.toggleDictation)
        add(t(state.paused ? "Resume Post-Processing" : "Pause Post-Processing"), handler: actions.togglePause)
        add(
            t(state.translationEnabled ? "Disable English Translation" : "Enable English Translation"),
            handler: actions.toggleTranslation
        )
        add(t("Copy Last Transcript"), enabled: state.hasRecentTranscript, handler: actions.copyLast)
        menu.addItem(.separator())
        add(t("Open Handy"), handler: actions.openHandy)
        add(t("Open History"), handler: actions.openHistory)
        add(t("Open Voice Studio"), handler: actions.openVoiceStudio)
        menu.addItem(.separator())
        add(t("Quit Handy"), handler: actions.quit)
        return menu
    }
}

enum HandyIntentError: Error, LocalizedError, Equatable, Sendable {
    case notConnected
    case noTranscript
    case invalidAudioFile
    case engineFailed(String)

    var errorDescription: String? {
        switch self {
        case .notConnected:
            return "Handy is not connected to its engine."
        case .noTranscript:
            return "No recent dictation is available."
        case .invalidAudioFile:
            return "The selected file is not a supported audio format."
        case .engineFailed(let message):
            return message
        }
    }
}

enum HandyIntentAudioStaging {
    static let maxAge: TimeInterval = 24 * 60 * 60

    static var directory: URL {
        FileManager.default.temporaryDirectory.appendingPathComponent("handy-intent-imports", isDirectory: true)
    }

    static func stage(data: Data, fileExtension: String, now: Date = Date(), directory: URL = HandyIntentAudioStaging.directory) throws -> URL {
        let fileManager = FileManager.default
        do {
            try fileManager.createDirectory(at: directory, withIntermediateDirectories: true)
            sweep(directory: directory, now: now)
            let url = directory
                .appendingPathComponent(UUID().uuidString.lowercased())
                .appendingPathExtension(fileExtension)
            try data.write(to: url, options: .atomic)
            return url
        } catch {
            throw HandyIntentError.engineFailed(error.localizedDescription)
        }
    }

    static func sweep(directory: URL, now: Date = Date()) {
        let fileManager = FileManager.default
        let keys: Set<URLResourceKey> = [.isRegularFileKey, .contentModificationDateKey, .creationDateKey]
        guard let urls = try? fileManager.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: Array(keys),
            options: [.skipsHiddenFiles]
        ) else { return }
        let cutoff = now.addingTimeInterval(-maxAge)
        for url in urls {
            guard let values = try? url.resourceValues(forKeys: keys),
                  values.isRegularFile == true,
                  let date = values.contentModificationDate ?? values.creationDate,
                  date < cutoff
            else { continue }
            try? fileManager.removeItem(at: url)
        }
    }
}

/// Shared bridge so App Intents can reach the live `AppRuntime`.
@MainActor
final class HandyIntentBridge {
    static let shared = HandyIntentBridge()
    weak var runtime: AppRuntime?

    func requireRuntime() throws -> AppRuntime {
        guard let runtime, runtime.hud.connected else { throw HandyIntentError.notConnected }
        return runtime
    }

    @discardableResult
    func copyLastTranscript() async throws -> String {
        try await requireRuntime().copyLastTranscript()
    }
}

@available(macOS 15.0, *)
struct ToggleDictationIntent: AppIntent {
    static let title: LocalizedStringResource = "Toggle Dictation"
    static let description = IntentDescription("Starts or stops dictation in Handy.")
    static let openAppWhenRun = false

    func perform() async throws -> some IntentResult {
        try await Task { @MainActor in
            let runtime = try HandyIntentBridge.shared.requireRuntime()
            runtime.handle(deepLink: .toggleDictation)
        }.value
        return .result()
    }
}

@available(macOS 15.0, *)
struct ToggleTranslationIntent: AppIntent {
    static let title: LocalizedStringResource = "Toggle Translation"
    static let description = IntentDescription("Enables or disables English translation in Handy.")
    static let openAppWhenRun = false

    func perform() async throws -> some IntentResult {
        try await Task { @MainActor in
            let runtime = try HandyIntentBridge.shared.requireRuntime()
            runtime.handle(deepLink: .toggleTranslation)
        }.value
        return .result()
    }
}

@available(macOS 15.0, *)
struct TogglePostProcessPauseIntent: AppIntent {
    static let title: LocalizedStringResource = "Toggle Post-Processing Pause"
    static let description = IntentDescription("Pauses or resumes automatic post-processing in Handy.")
    static let openAppWhenRun = false

    func perform() async throws -> some IntentResult {
        try await Task { @MainActor in
            let runtime = try HandyIntentBridge.shared.requireRuntime()
            runtime.handle(deepLink: .togglePostProcessPause)
        }.value
        return .result()
    }
}

@available(macOS 15.0, *)
struct CopyLastTranscriptIntent: AppIntent {
    static let title: LocalizedStringResource = "Copy Last Transcript"
    static let description = IntentDescription("Copies the most recent Handy transcript to the clipboard.")
    static let openAppWhenRun = false

    func perform() async throws -> some IntentResult & ReturnsValue<String> {
        let text = try await Task { @MainActor in
            try await HandyIntentBridge.shared.copyLastTranscript()
        }.value
        return .result(value: text)
    }
}

@available(macOS 15.0, *)
struct TranscribeAudioFileIntent: AppIntent {
    static let title: LocalizedStringResource = "Transcribe Audio File"
    static let description = IntentDescription("Queues an audio file for transcription in Handy.")
    static let openAppWhenRun = false

    @Parameter(title: "Audio File")
    var file: IntentFile

    func perform() async throws -> some IntentResult {
        let file = self.file
        let sourceName = file.fileURL?.lastPathComponent ?? file.filename
        let ext = (sourceName as NSString).pathExtension.lowercased()
        guard !ext.isEmpty, HandyAudioDrop.supportedExtensions.contains(ext) else {
            throw HandyIntentError.invalidAudioFile
        }
        let data: Data
        do {
            if let fileURL = file.fileURL {
                data = try Data(contentsOf: fileURL)
            } else {
                data = file.data
            }
        } catch {
            throw HandyIntentError.invalidAudioFile
        }
        let url = try HandyIntentAudioStaging.stage(data: data, fileExtension: ext)
        let path = url.path
        try await Task { @MainActor in
            let runtime = try HandyIntentBridge.shared.requireRuntime()
            runtime.importAudioFiles([path])
        }.value
        return .result()
    }
}

@available(macOS 15.0, *)
struct HandyAppShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: ToggleDictationIntent(),
            phrases: [
                "Start dictation in \(.applicationName)",
                "Stop dictation in \(.applicationName)",
            ],
            shortTitle: "Toggle Dictation",
            systemImageName: "waveform"
        )
        AppShortcut(
            intent: ToggleTranslationIntent(),
            phrases: ["Toggle translation in \(.applicationName)"],
            shortTitle: "Toggle Translation",
            systemImageName: "character.bubble"
        )
        AppShortcut(
            intent: TogglePostProcessPauseIntent(),
            phrases: ["Pause post-processing in \(.applicationName)"],
            shortTitle: "Pause Post-Processing",
            systemImageName: "pause.circle"
        )
        AppShortcut(
            intent: CopyLastTranscriptIntent(),
            phrases: ["Copy last transcript in \(.applicationName)"],
            shortTitle: "Copy Last Transcript",
            systemImageName: "doc.on.doc"
        )
    }
}
