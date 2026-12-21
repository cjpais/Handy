import AppKit
import SwiftUI

@MainActor
struct SnapshotFixtures {
    static let now = Date(timeIntervalSince1970: 1_796_900_400)
    let window = MainWindowModel()
    let advanced = AdvancedState()
    let menu: MenuBarModel
    let hudStates: [HudState]

    init(theme: String) throws {
        var advancedSettings = PhaseN3Settings()
        advancedSettings.vadEnabled = false
        advancedSettings.appendTrailingSpace = true
        advancedSettings.clipboardHandling = "copy_on_failure"
        advancedSettings.historyLimit = 250
        advancedSettings.hudRenderer = "native_hud"
        advanced.settings = advancedSettings
        advanced.historyLimitDraft = String(advancedSettings.historyLimit)
        advanced.controlApiPortDraft = String(advancedSettings.controlApiPort)

        window.connected = true
        window.hud.setConnected(true)
        window.hud.micRMS = 0.23
        window.settings = SettingsPayload(
            appLanguage: "ru", theme: theme, voiceHermesMode: "hybrid",
            selectedModel: "parakeet", selectedLanguage: "ru", postProcessEnabled: true,
            selectedMicrophone: "built-in", audioFeedback: true,
            bindings: Dictionary(uniqueKeysWithValues: [
                ("transcribe", "option+space"),
                ("transcribe_with_post_process", "option+shift+space"),
                ("voice_mode", "option+v"),
            ].map { id, shortcut in
                (id, ShortcutBindingInfo(id: id, name: ["transcribe": "Dictate", "transcribe_with_post_process": "Post-Processing",
                                                    "voice_mode": "Voice Mode"][id] ?? id, description: "",
                                         defaultBinding: shortcut, currentBinding: shortcut))
            })
        )
        window.audioDevices = try HandyJSON.decoder.decode(AudioDevicesResponse.self, from: Data("""
        {"microphones":[{"index":"built-in","name":"Микрофон MacBook Pro","is_default":true}],
         "output_devices":[{"index":"default","name":"Динамики MacBook Pro","is_default":true}]}
        """.utf8))
        window.models = [
            Self.engine("parakeet", "Parakeet V3", "Быстрая локальная диктовка на 25 языках.",
                        size: 478, accuracy: 0.89, speed: 0.96, downloaded: true, recommended: true),
            Self.engine("gigaam", "GigaAM v3", "Распознавание русской речи.", size: 466,
                        accuracy: 0.94, speed: 0.82, downloaded: true),
            Self.engine("whisper", "Whisper Large V3 Turbo", "Многоязычная модель с переводом на английский.",
                        size: 808, accuracy: 0.92, speed: 0.69, downloading: true),
        ]
        window.modelLoadStatus = ModelLoadStatus(isLoaded: true, currentModel: "parakeet")
        window.applyModelDownloadProgress(modelId: "whisper", progress: 0.42, status: "downloading")
        window.history = [
            Self.history(1, minutes: 2, title: "Заметки к релизу", text: "Добавить скриншоты для светлой темы.", source: "Cursor"),
            Self.history(2, minutes: 14, title: "План на неделю", text: "Сверить макеты перед встречей.", source: "Заметки"),
            Self.history(3, minutes: 120, title: "Задача для команды", text: "Уточнить подписи для голосового режима.", source: "Slack"),
        ]
        window.playingHistoryId = window.history.first?.id
        window.voice.uiState = Self.voiceState()
        window.voice.draft = "Добавь обработку ошибок"

        menu = MenuBarModel(window: window)
        menu.fetchesEnabled = false
        menu.models = window.models
        menu.history = window.history
        menu.copiedHistoryId = window.history.first?.id
        menu.activeApp = ActiveAppResponse(bundleId: "com.todesktop.cursor", appName: "Cursor", matchedProfileId: "cursor")
        menu.profiles = try HandyJSON.decoder.decode([AppProfile].self, from: Data("""
        [{"id":"cursor","name":"Cursor","enabled":true}]
        """.utf8))

        var recording = UiSnapshot.idle()
        recording.phase = "recording"
        recording.lang = "ru"
        recording.profile = "Cursor"
        recording.dictation = DictationContext(postProcess: true, editor: true, local: true,
                                                translateToEnglish: false,
                                                startedAtMs: UInt64(Self.now.timeIntervalSince1970 - 7) * 1000)
        var live = recording
        live.partialText = "Подготовим примеры для новой версии Handy."
        live.translated = "Let’s prepare examples for the new version of Handy."
        var working = UiSnapshot.idle()
        working.phase = "processing"
        working.dictation = recording.dictation
        var voice = UiSnapshot.idle()
        voice.voiceActive = true
        voice.voiceMode = "brainstorm"
        voice.voiceStatus = "listening"
        voice.hermesPendingCount = 1
        voice.hermesSummary = "Прочитать README.md"
        var secure = UiSnapshot.idle()
        secure.secureInput = true
        var notice = UiSnapshot.idle()
        notice.noticeCode = "NoMicrophone"
        notice.noticeLevel = "error"
        notice.noticeCleared = false
        hudStates = [recording, live, working, voice, secure, notice].map {
            let hud = HudState()
            hud.appearance.appLanguage = .ru
            hud.setConnected(true)
            hud.apply(snapshot: $0)
            hud.micRMS = 0.23
            hud.waveformBars = [0.18, 0.38, 0.64, 0.88, 0.53, 0.75, 0.48, 0.34, 0.23]
            return hud
        }
    }

    private static func engine(
        _ id: String, _ name: String, _ description: String, size: UInt64, accuracy: Float, speed: Float,
        downloaded: Bool = false, recommended: Bool = false, downloading: Bool = false
    ) -> ModelInfo {
        ModelInfo(id: id, name: name, description: description, filename: id + ".gguf", sizeMb: size,
                  isDownloaded: downloaded, isDownloading: downloading, partialSize: 0,
                  accuracyScore: accuracy, speedScore: speed, supportsTranslation: id == "whisper",
                  isRecommended: recommended, supportedLanguages: id == "gigaam" ? ["ru"] : ["ru", "en", "de"],
                  supportsLanguageSelection: true, isCustom: false, supportsStreaming: true,
                  supportsLanguageDetection: id != "gigaam")
    }

    private static func history(_ id: Int64, minutes: Int, title: String, text: String, source: String) -> HistoryEntry {
        HistoryEntry(id: id, fileName: "dictation-\(id).wav",
                     timestamp: Int64(now.timeIntervalSince1970) - Int64(minutes * 60),
                     saved: id == 1, title: title, transcriptionText: text, postProcessedText: nil,
                     postProcessPrompt: nil, postProcessRequested: false, sourceName: source,
                     language: "ru", languageSource: "setting")
    }

    private static func voiceState() -> VoiceUiState {
        var voice = VoiceUiState.idle()
        voice.active = true
        voice.startedAtMs = Int64(now.timeIntervalSince1970 - 73) * 1000
        voice.activeMicrophone = "MacBook Pro"
        voice.inputLevel = 0.23
        voice.conversationState = "listening"
        voice.hermesConnected = true
        voice.planGoal = "Проверить путь от записи до текста."
        voice.planMarkdown = """
        - [x] Подключить микрофон
        - [ ] Проверить распознавание
        """
        voice.tasks = [
            VoiceTaskDto(taskId: "read-docs", label: "Прочитать документацию", workState: "working",
                         progress: "Ждёт разрешения",
                         pendingApproval: VoiceApprovalDto(description: "Открыть README.md", command: "cat README.md",
                                                           choices: ["once", "session", "deny"], requestId: "read-1")),
        ]
        voice.diagrams = [
            VoiceDiagramDto(id: "pipeline", title: "Схема диктовки",
                            mermaid: "flowchart LR\nA[Микрофон] --> B[Модель]\nB --> C[Текст]", updatedAtMs: 0),
        ]
        voice.transcript = [
            VoiceTranscriptItemDto(id: 1, role: "user", content: "Давай набросаем план проверки диктовки."),
            VoiceTranscriptItemDto(id: 2, role: "assistant", content: "Начнём с микрофона, затем проверим распознавание и вставку текста."),
            VoiceTranscriptItemDto(id: 3, role: "user", content: "И добавим пример для русского языка."),
        ]
        return voice
    }
}

@MainActor
enum SnapshotRenderer {
    private struct CaptureError: LocalizedError {
        let name: String
        var errorDescription: String? { "Unable to capture \(name)" }
    }

    static func render(to directory: URL) throws {
        _ = NSApplication.shared
        NSApp.setActivationPolicy(.prohibited)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let client = ControlApiClient()
        for theme in ["dark", "light"] {
            let fixtures = try SnapshotFixtures(theme: theme)
            let dark = theme == "dark"
            let scheme: ColorScheme = dark ? .dark : .light
            var sections: [(MainWindowSection, String)] = [
                (.voiceMode, "voice"), (.general, "general"), (.advanced, "advanced"),
            ]
            if dark { sections += [(.models, "models"), (.history, "history")] }
            for (section, name) in sections {
                fixtures.window.selectedSection = section
                var size = MainWindowController.initialSize
                if section == .advanced { size.height = 890 }
                try capture(MainWindowView(model: fixtures.window, client: client, snapshot: true,
                                           snapshotAdvancedState: fixtures.advanced),
                            size: size, scheme: scheme,
                            name: "main-\(name)-\(theme)", directory: directory)
            }
            if dark {
                fixtures.window.selectedSection = .voiceMode
                try capture(MainWindowView(model: fixtures.window, client: client, snapshot: true),
                            size: MainWindowController.minimumSize, scheme: scheme,
                            name: "main-voice-compact", directory: directory)
                fixtures.window.voice.uiState = .idle()
                fixtures.window.voice.draft = ""
                fixtures.window.voice.sessions = [
                    VoiceSessionRecordSummary(id: "review", filename: "review.md", path: "review.md",
                                              title: "Проверка диктовки и перевода", createdAtMs: Int64(SnapshotFixtures.now.timeIntervalSince1970) * 1000,
                                              turnCount: 3, diagramCount: 1, mode: "brainstorm")
                ]
                try capture(MainWindowView(model: fixtures.window, client: client, snapshot: true),
                            size: MainWindowController.initialSize, scheme: scheme,
                            name: "main-voice-idle", directory: directory)
            }
            fixtures.window.hud.apply(snapshot: fixtures.hudStates[0].snapshot)
            try capture(
                MenuBarView(hud: fixtures.window.hud, menu: fixtures.menu, client: client, snapshotDate: SnapshotFixtures.now)
                    .fixedSize(),
                size: nil, scheme: scheme, name: "menubar-\(theme)", directory: directory
            )
            if dark {
                try capture(hudBoard(fixtures.hudStates, client: client),
                            size: NSSize(width: 500, height: 550), scheme: .dark,
                            name: "hud-states-dark", directory: directory)
            }
        }
    }

    private static func hudBoard(_ states: [HudState], client: ControlApiClient) -> some View {
        let chrome = NotchChrome()
        chrome.hasNotch = true
        chrome.notchInset = 13
        return VStack(spacing: 16) {
            ForEach(Array(states.enumerated()), id: \.offset) { index, state in
                NotchHudView(state: state, client: client, chrome: chrome, snapshotDate: SnapshotFixtures.now)
                    .frame(width: NotchLayout.hudSize(for: state).width, height: index == 1 ? 110 : index == 3 ? 61 : 53)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background { RoseWindowBackdrop(frosted: false) }
    }

    private static func capture<V: View>(
        _ view: V, size: NSSize?, scheme: ColorScheme, name: String, directory: URL
    ) throws {
        let hosting = NSHostingView(rootView: view
            .environment(\.colorScheme, scheme)
            .environment(\.roseSnapshot, true)
            .environment(\.timeZone, TimeZone(secondsFromGMT: 0) ?? .gmt))
        let appearance = NSAppearance(named: scheme == .dark ? .darkAqua : .aqua)
        hosting.appearance = appearance
        let bounds = NSRect(origin: .zero, size: size ?? hosting.fittingSize)
        let window = NSWindow(contentRect: bounds, styleMask: .borderless, backing: .buffered, defer: false)
        window.appearance = appearance
        window.contentView = hosting
        hosting.frame = bounds
        hosting.layoutSubtreeIfNeeded()

        guard let format = hosting.bitmapImageRepForCachingDisplay(in: bounds),
              let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil,
                                           pixelsWide: Int(bounds.width * 2), pixelsHigh: Int(bounds.height * 2),
                                           bitsPerSample: format.bitsPerSample, samplesPerPixel: format.samplesPerPixel,
                                           hasAlpha: format.hasAlpha, isPlanar: format.isPlanar,
                                           colorSpaceName: format.colorSpaceName,
                                           bitmapFormat: format.bitmapFormat, bytesPerRow: 0, bitsPerPixel: 0)
        else { throw CaptureError(name: name) }
        bitmap.size = bounds.size
        hosting.cacheDisplay(in: bounds, to: bitmap)
        guard let png = bitmap.representation(using: .png, properties: [:]) else { throw CaptureError(name: name) }
        let url = directory.appendingPathComponent(name + ".png")
        try png.write(to: url, options: .atomic)
        print(url.path)
    }
}
