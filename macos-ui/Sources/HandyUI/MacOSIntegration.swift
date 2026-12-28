import AppIntents
import AppKit
import Foundation
import Observation
import UserNotifications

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

    var requiresConfirmation: Bool {
        switch self {
        case .openSection: false
        case .toggleDictation, .toggleTranslation, .togglePostProcessPause, .copyLastTranscript: true
        }
    }

    /// English localization key describing the action. Pass through `t(...)`
    /// before showing it to the user.
    var confirmationDescription: String {
        switch self {
        case .openSection: ""
        case .toggleDictation: "Start or stop dictation?"
        case .toggleTranslation: "Toggle English translation?"
        case .togglePostProcessPause: "Pause or resume post-processing?"
        case .copyLastTranscript: "Copy the last transcript to the clipboard?"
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

private final class HandyIntentLanguageBox: @unchecked Sendable {
    private let lock = NSLock()
    private var value: AppLanguage = .en

    func get() -> AppLanguage {
        lock.lock()
        defer { lock.unlock() }
        return value
    }

    func set(_ language: AppLanguage) {
        lock.lock()
        value = language
        lock.unlock()
    }
}

private let handyIntentLanguageBox = HandyIntentLanguageBox()

/// Shared bridge so App Intents can reach the live `AppRuntime`.
@MainActor
final class HandyIntentBridge {
    static let shared = HandyIntentBridge()
    weak var runtime: AppRuntime?

    nonisolated static var currentLanguage: AppLanguage {
        handyIntentLanguageBox.get()
    }

    nonisolated static func updateLanguage(_ language: AppLanguage) {
        handyIntentLanguageBox.set(language)
    }

    func requireRuntime() throws -> AppRuntime {
        guard let runtime, runtime.hud.connected else { throw HandyIntentError.notConnected }
        return runtime
    }

    @discardableResult
    func copyLastTranscript() async throws -> String {
        try await requireRuntime().copyLastTranscript()
    }

    func applyFocusFilter(englishTranslation: Bool?, pausePostProcessing: Bool?) async throws {
        let runtime = try requireRuntime()
        try await runtime.applyFocusFilter(
            englishTranslation: englishTranslation,
            pausePostProcessing: pausePostProcessing
        )
    }

    func setLanguage(_ code: String) async throws {
        let runtime = try requireRuntime()
        _ = try await runtime.client.patchSettings(
            SettingsPatch(["selected_language": .string(code)])
        )
    }

    func startMeeting() async throws {
        let runtime = try requireRuntime()
        runtime.mainWindow.open(section: .meetings)
        await runtime.windowModel.meetings.start(client: runtime.client)
        if let error = runtime.windowModel.meetings.error {
            throw HandyIntentError.engineFailed(error)
        }
        guard runtime.windowModel.meetings.isRecording else {
            throw HandyIntentError.engineFailed("Could not start meeting recording.")
        }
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
struct HandyFocusFilter: SetFocusFilterIntent {
    static let title: LocalizedStringResource = "Set Handy Dictation Mode"
    static let description = IntentDescription("Sets Handy's English translation and post-processing pause while a Focus is active.")

    @Parameter(title: "English Translation")
    var englishTranslation: Bool?

    @Parameter(title: "Pause Post-Processing")
    var pausePostProcessing: Bool?

    var displayRepresentation: DisplayRepresentation {
        let t = L10n(language: HandyIntentBridge.currentLanguage)
        var parts: [String] = []
        if let englishTranslation {
            parts.append(t(englishTranslation ? "English Translation On" : "English Translation Off"))
        }
        if let pausePostProcessing {
            parts.append(t(pausePostProcessing ? "Post-Processing Paused" : "Post-Processing Active"))
        }
        let subtitle = parts.isEmpty ? t("No Changes") : parts.joined(separator: " · ")
        return DisplayRepresentation(
            title: "Handy",
            subtitle: LocalizedStringResource(stringLiteral: subtitle)
        )
    }

    func perform() async throws -> some IntentResult {
        let translation = englishTranslation
        let pause = pausePostProcessing
        try await Task { @MainActor in
            try await HandyIntentBridge.shared.applyFocusFilter(
                englishTranslation: translation,
                pausePostProcessing: pause
            )
        }.value
        return .result()
    }
}

@available(macOS 15.0, *)
struct SwitchLanguageIntent: AppIntent {
    static let title: LocalizedStringResource = "Switch Language"
    static let description = IntentDescription("Sets the spoken language Handy listens for.")
    static let openAppWhenRun = false

    @Parameter(title: "Language Code")
    var language: String

    func perform() async throws -> some IntentResult {
        let code = language.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !code.isEmpty else {
            throw HandyIntentError.engineFailed("Language code cannot be empty.")
        }
        try await Task { @MainActor in
            try await HandyIntentBridge.shared.setLanguage(code)
        }.value
        return .result()
    }
}

@available(macOS 15.0, *)
struct StartMeetingIntent: AppIntent {
    static let title: LocalizedStringResource = "Start Meeting Recording"
    static let description = IntentDescription("Opens Meetings in Handy and starts a meeting recording.")
    static let openAppWhenRun = true

    func perform() async throws -> some IntentResult {
        try await Task { @MainActor in
            try await HandyIntentBridge.shared.startMeeting()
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
        AppShortcut(
            intent: SwitchLanguageIntent(),
            phrases: ["Switch language in \(.applicationName)"],
            shortTitle: "Switch Language",
            systemImageName: "globe"
        )
        AppShortcut(
            intent: StartMeetingIntent(),
            phrases: ["Start meeting in \(.applicationName)"],
            shortTitle: "Start Meeting",
            systemImageName: "person.2.wave.2"
        )
    }
}

@MainActor
final class HandyServicesProvider: NSObject {
    weak var runtime: AppRuntime?

    private var strings: L10n {
        L10n(language: runtime?.windowModel.appLanguage ?? AppLanguage.resolve(nil))
    }

    private final class ResultBox: @unchecked Sendable {
        private let lock = NSLock()
        private var value: Result<String, Error>?

        func set(_ result: Result<String, Error>) {
            lock.lock()
            value = result
            lock.unlock()
        }

        func get() -> Result<String, Error>? {
            lock.lock()
            defer { lock.unlock() }
            return value
        }
    }

    @objc func cleanUpText(
        _ pboard: NSPasteboard,
        userData: String?,
        error: AutoreleasingUnsafeMutablePointer<NSString>
    ) {
        processSelectedText(pboard, translate: false, error: error)
    }

    @objc func translateText(
        _ pboard: NSPasteboard,
        userData: String?,
        error: AutoreleasingUnsafeMutablePointer<NSString>
    ) {
        processSelectedText(pboard, translate: true, error: error)
    }

    @objc func transcribeFiles(
        _ pboard: NSPasteboard,
        userData: String?,
        error: AutoreleasingUnsafeMutablePointer<NSString>
    ) {
        var urls = pboard.readObjects(
            forClasses: [NSURL.self],
            options: [.urlReadingFileURLsOnly: true]
        ) as? [URL] ?? []
        if urls.isEmpty,
           let names = pboard.propertyList(forType: NSPasteboard.PasteboardType("NSFilenamesPboardType")) as? [String] {
            urls = names.map { URL(fileURLWithPath: $0) }
        }
        let paths = HandyAudioDrop.filterSupportedAudioPaths(urls)
        guard !paths.isEmpty else {
            error.pointee = strings("Select one or more supported audio files.") as NSString
            return
        }
        guard let runtime else {
            error.pointee = strings("Handy is not available.") as NSString
            return
        }
        runtime.importAudioFiles(paths)
    }

    private func processSelectedText(
        _ pboard: NSPasteboard,
        translate: Bool,
        error: AutoreleasingUnsafeMutablePointer<NSString>
    ) {
        guard let raw = pboard.string(forType: .string),
              !raw.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            error.pointee = strings("No text was selected.") as NSString
            return
        }
        guard let runtime else {
            error.pointee = strings("Handy is not available.") as NSString
            return
        }
        let client = runtime.client
        let box = ResultBox()
        let done = DispatchSemaphore(value: 0)
        // Services handlers are synchronous on the main thread; the IPC call
        // must run off the main actor so it can complete while we wait.
        Task.detached(priority: .userInitiated) {
            do {
                let result = try await client.processText(raw, translate: translate)
                box.set(.success(result))
            } catch {
                box.set(.failure(error))
            }
            done.signal()
        }
        if done.wait(timeout: .now() + 15) == .timedOut {
            error.pointee = strings("Handy did not respond in time.") as NSString
            return
        }
        switch box.get() {
        case .success(let text):
            pboard.clearContents()
            pboard.setString(text, forType: .string)
        case .failure(let failure):
            error.pointee = (strings(MainWindowModel.errorMessage(failure)) as NSString)
        case .none:
            error.pointee = strings("Handy could not process the selected text.") as NSString
        }
    }
}

@MainActor
final class HandyNotificationManager: NSObject, UNUserNotificationCenterDelegate {
    static let hermesCategoryIdentifier = "HANDY_HERMES_APPROVAL"
    static let approveActionIdentifier = "APPROVE_HERMES"
    static let denyActionIdentifier = "DENY_HERMES"
    static let transcriptionCategoryIdentifier = "HANDY_TRANSCRIPTION_DONE"
    static let openHistoryActionIdentifier = "OPEN_HISTORY"
    static let copyTranscriptActionIdentifier = "COPY_TRANSCRIPT"

    static var supportsUserNotifications: Bool {
        guard let bundleID = Bundle.main.bundleIdentifier, !bundleID.isEmpty else { return false }
        return Bundle.main.bundleURL.pathExtension == "app"
    }

    static func makeCategories(language: AppLanguage = .en) -> [UNNotificationCategory] {
        let t = L10n(language: language)
        let approve = UNNotificationAction(
            identifier: approveActionIdentifier,
            title: t("Approve"),
            options: []
        )
        let deny = UNNotificationAction(
            identifier: denyActionIdentifier,
            title: t("Deny"),
            options: [.destructive]
        )
        let hermes = UNNotificationCategory(
            identifier: hermesCategoryIdentifier,
            actions: [approve, deny],
            intentIdentifiers: [],
            options: []
        )
        let openHistory = UNNotificationAction(
            identifier: openHistoryActionIdentifier,
            title: t("Open History"),
            options: [.foreground]
        )
        let copy = UNNotificationAction(
            identifier: copyTranscriptActionIdentifier,
            title: t("Copy"),
            options: []
        )
        let transcription = UNNotificationCategory(
            identifier: transcriptionCategoryIdentifier,
            actions: [openHistory, copy],
            intentIdentifiers: [],
            options: []
        )
        return [hermes, transcription]
    }

    private let client: ControlApiClient?
    private weak var mainWindow: MainWindowController?
    private weak var windowModel: MainWindowModel?
    private var installed = false
    private(set) var notifiedApprovalIds: Set<String> = []
    private(set) var notifiedTranscriptionIds: Set<Int64> = []

    init(
        client: ControlApiClient? = nil,
        mainWindow: MainWindowController? = nil,
        windowModel: MainWindowModel? = nil
    ) {
        self.client = client
        self.mainWindow = mainWindow
        self.windowModel = windowModel
        super.init()
    }

    private var strings: L10n {
        L10n(language: windowModel?.appLanguage ?? HandyIntentBridge.currentLanguage)
    }

    func install() {
        guard Self.supportsUserNotifications, !installed else { return }
        installed = true
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        registerCategories(language: strings.language)
        center.requestAuthorization(options: [.alert, .sound]) { _, _ in }
    }

    func registerCategories(language: AppLanguage) {
        guard Self.supportsUserNotifications else { return }
        UNUserNotificationCenter.current()
            .setNotificationCategories(Set(Self.makeCategories(language: language)))
    }

    @discardableResult
    func claimApprovalNotification(_ approvalId: String) -> Bool {
        let id = approvalId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !id.isEmpty else { return false }
        return notifiedApprovalIds.insert(id).inserted
    }

    @discardableResult
    func claimTranscriptionNotification(_ entryId: Int64) -> Bool {
        notifiedTranscriptionIds.insert(entryId).inserted
    }

    func notifyHermesApproval(taskId: String, approvalId: String, summary: String) {
        guard !taskId.isEmpty, claimApprovalNotification(approvalId) else { return }
        guard Self.supportsUserNotifications else { return }
        let content = UNMutableNotificationContent()
        content.title = strings("Approval Required")
        content.body = summary.isEmpty ? strings("Hermes is waiting for your approval.") : summary
        content.categoryIdentifier = Self.hermesCategoryIdentifier
        content.userInfo = [
            "task_id": taskId,
            "approval_id": approvalId,
            "summary": summary,
        ]
        let request = UNNotificationRequest(
            identifier: "hermes-approval-\(approvalId)",
            content: content,
            trigger: nil
        )
        UNUserNotificationCenter.current().add(request)
    }

    func notifyTranscriptionDone(entryId: Int64, preview: String) {
        guard windowModel?.windowVisible != true else { return }
        let trimmed = preview.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, claimTranscriptionNotification(entryId) else { return }
        guard Self.supportsUserNotifications else { return }
        let content = UNMutableNotificationContent()
        content.title = strings("Transcription Ready")
        content.body = String(trimmed.prefix(240))
        content.categoryIdentifier = Self.transcriptionCategoryIdentifier
        content.userInfo = [
            "entry_id": entryId,
            "preview": trimmed,
        ]
        let request = UNNotificationRequest(
            identifier: "transcription-\(entryId)",
            content: content,
            trigger: nil
        )
        UNUserNotificationCenter.current().add(request)
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .sound])
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let action = response.actionIdentifier
        let content = response.notification.request.content
        let info = content.userInfo
        let category = content.categoryIdentifier
        let taskId = info["task_id"] as? String
        let approvalId = info["approval_id"] as? String
        let preview = info["preview"] as? String
        final class CompletionBox: @unchecked Sendable {
            let handler: () -> Void
            init(_ handler: @escaping () -> Void) { self.handler = handler }
        }
        let completion = CompletionBox(completionHandler)
        Task { @MainActor [weak self] in
            await self?.handleNotificationAction(
                action: action,
                category: category,
                taskId: taskId,
                approvalId: approvalId,
                preview: preview
            )
            completion.handler()
        }
    }

    private func handleNotificationAction(
        action: String,
        category: String,
        taskId: String?,
        approvalId: String?,
        preview: String?
    ) async {
        if action == Self.approveActionIdentifier || action == Self.denyActionIdentifier {
            guard let taskId, !taskId.isEmpty, let approvalId, !approvalId.isEmpty, let client else { return }
            let decision: HermesApprovalDecision = action == Self.approveActionIdentifier ? .once : .deny
            _ = try? await client.respondToHermesApproval(
                taskId: taskId,
                approvalId: approvalId,
                decision: decision
            )
            notifiedApprovalIds.remove(approvalId)
            return
        }
        if action == Self.copyTranscriptActionIdentifier {
            guard let preview, !preview.isEmpty else { return }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setString(preview, forType: .string)
            return
        }
        if action == Self.openHistoryActionIdentifier || category.isEmpty || action == UNNotificationDefaultActionIdentifier {
            mainWindow?.open(section: .history)
        }
    }
}
