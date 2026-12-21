import Foundation
import SwiftUI
import Testing
@testable import HandyUI

@Suite("Native appearance, localization and navigation")
struct RoseGlassTests {
    @Test(arguments: [
        RoseMotion(reduceMotion: true),
        RoseMotion(reduceMotion: false, snapshot: true),
    ])
    func disabledMotionHasNoAnimations(motion: RoseMotion) {
        #expect(!motion.enabled)
        #expect(motion.snappy == nil)
        #expect(motion.glide == nil)
        #expect(motion.reveal == nil)
        #expect(motion.gentle == nil)
        #expect(motion.progress == nil)
        #expect(motion.meter == nil)
    }

    @Test func defaultMotionHasAnimations() {
        let motion = RoseMotion(reduceMotion: false)
        #expect(motion.enabled)
        #expect(motion.snappy != nil)
        #expect(motion.glide != nil)
        #expect(motion.reveal != nil)
        #expect(motion.gentle != nil)
        #expect(motion.progress != nil)
        #expect(motion.meter != nil)
    }

    @Test func languageResolution() {
        #expect(AppLanguage.resolve("en") == .en)
        #expect(AppLanguage.resolve("en-GB", preferredLanguages: ["ru"]) == .en)
        #expect(AppLanguage.resolve("ru") == .ru)
        #expect(AppLanguage.resolve("ru-RU") == .ru)
        #expect(AppLanguage.resolve("auto", preferredLanguages: ["fr", "ru-RU"]) == .ru)
        #expect(AppLanguage.resolve("", preferredLanguages: ["ru"]) == .ru)
        #expect(AppLanguage.resolve(nil, preferredLanguages: []) == .en)
        #expect(AppLanguage.resolve("de", preferredLanguages: ["ru"]) == .en)
    }

    @Test func localizedSurfacesAndNotices() {
        let english = L10n(language: .en)
        let russian = L10n(language: .ru)
        let surfaces = MainWindowSection.allCases.map(\.title) + SidebarGroup.allCases.map(\.rawValue)
            + ["Secure Input", "Voice Canvas", "Recent Dictations", "Dictate", "App Language",
               "Appearance", "Active Engine", "Finish Setup", "Live Plan", "Diagram",
               "Select Model", "No Downloaded Models", "Unload Model", "Manage Models…"]
        for key in surfaces {
            #expect(!english(key).isEmpty)
            #expect(!russian(key).isEmpty)
            #expect(russian(key) != english(key))
        }
        let codes = [
            "TranscriptionFailed", "PasteFailed", "PasteCopied", "ReeditUnavailable",
            "PasteBlockedElevated", "NoMicrophone", "MicrophoneSilent", "MicPermissionDenied",
            "RecordingFailed", "ModelLoadFailed", "NoModelSelected", "PostProcessFailed",
            "FileTranscriptionFailed", "FilePostProcessFailed",
        ]
        for code in codes {
            let en = NoticeTitles.title(for: code, language: .en)
            let ru = NoticeTitles.title(for: code, language: .ru)
            #expect(!en.isEmpty && !ru.isEmpty)
            #expect(en != ru)
        }
        #expect(ShortcutKeyFormatter.displayName(for: "option+space", language: .ru) == "⌥ Пробел")
    }

    @MainActor @Test func settingsChangeAcrossSurfaces() throws {
        let window = MainWindowModel()
        let menu = MenuBarModel(window: window)
        let payload = try HandyJSON.decoder.decode(
            SettingsPayload.self,
            from: Data(#"{"app_language":"ru-RU","theme":"dark","debug_mode":true}"#.utf8)
        )
        window.settings = payload
        #expect(window.debugMode)
        #expect(window.hud.workingLabel == "Расшифровка")
        #expect(menu.appearance.colorScheme == .dark)
        #expect(window.voice.appearance.appLanguage == .ru)
        window.settings = SettingsPatch([
            "app_language": .string("en"), "theme": .string("light"), "debug_mode": .bool(false),
        ]).applying(to: payload)
        #expect(window.hud.workingLabel == "Transcribing")
        #expect(menu.appearance.appLanguage == .en)
        #expect(window.voice.appearance.colorScheme == .light)
        #expect(!window.debugMode)
        window.settings = SettingsPayload(theme: "system")
        #expect(menu.appearance.colorScheme == nil)
    }

    @MainActor @Test func groupedSidebarAndDebugFallback() {
        #expect(SidebarGroup.workspace.sections(debugMode: false) == [.voiceMode, .history, .models])
        #expect(SidebarGroup.intelligence.sections(debugMode: false) == [.postProcessing, .automation])
        #expect(SidebarGroup.preferences.sections(debugMode: false) == [.general, .advanced, .about])
        #expect(SidebarGroup.preferences.sections(debugMode: true) == [.general, .advanced, .debug, .about])
        let window = MainWindowModel()
        window.settings = SettingsPayload(debugMode: false)
        window.applyWindowTarget("debug")
        #expect(window.selectedSection == .general)
        window.settings?.debugMode = true
        window.applyWindowTarget("debug")
        #expect(window.selectedSection == .debug)
        window.settings?.debugMode = false
        #expect(window.selectedSection == .general)
        window.settings?.debugMode = true
        #expect(window.selectedSection == .general)
    }

    @MainActor @Test func staleReadsCannotReplaceNewerSettings() async throws {
        let window = MainWindowModel()
        let menu = MenuBarModel(window: window)
        let store = window.coordinator
        let old = SettingsPayload(appLanguage: "en", debugMode: false, theme: "light")
        let fresh = SettingsPayload(appLanguage: "ru", debugMode: true, theme: "dark")
        store.value = old
        let accepted = try await store.read {
            try await store.read { fresh }
            return old
        }
        #expect(!accepted)
        #expect(menu.settings == fresh)
        let beforePatch = try await store.read {
            try await store.write(optimistic: SettingsPatch(["app_language": .string("en")])) { _ in old }
            return fresh
        }
        #expect(!beforePatch)
        #expect(window.settings == old)
        #expect(menu.appearance.colorScheme == .light)
        #expect(window.hud.workingLabel == "Transcribing")
        #expect(!window.debugMode)
    }

    @MainActor @Test func failedWriteCannotRollbackANewerEdit() async throws {
        let window = MainWindowModel()
        let store = window.coordinator
        store.value = SettingsPayload(appLanguage: "en", debugMode: false, theme: "system")
        let first = SettingsPatch(["theme": .string("light")])
        let next = SettingsPatch(["theme": .string("dark"), "app_language": .string("ru"), "debug_mode": .bool(true)])
        // Hold the first request until the second mutation has been issued.
        let (started, signal) = AsyncStream<Void>.makeStream()
        let failing = Task { @MainActor in
            try await store.write(optimistic: first) { _ in
                signal.yield()
                while store.value?.theme == "light" { await Task.yield() }
                throw ControlApiError.invalidResponse
            }
        }
        for await _ in started { break }
        try await store.write(optimistic: next) { confirmed in
            #expect(confirmed.theme == "system")
            #expect(window.appearance.appLanguage == .ru)
            #expect(window.debugMode)
            return next.applying(to: confirmed)
        }
        _ = await failing.result
        #expect(window.settings?.theme == "dark")
        #expect(window.hud.workingLabel == "Расшифровка")
        do {
            try await store.write(optimistic: first) { _ in throw ControlApiError.invalidResponse }
            Issue.record("Expected a failed PATCH")
        } catch {
            #expect(window.settings?.theme == "dark")
            #expect(window.debugMode)
        }
    }

    @MainActor @Test func dictationTileFollowsRecordingBinding() throws {
        let window = MainWindowModel()
        let menu = MenuBarModel(window: window)
        let processed = "transcribe_with_post_process"
        window.settings = SettingsPayload(postProcessEnabled: true)
        #expect(menu.dictationBinding == "transcribe")
        window.settings?.bindings = [
            processed: ShortcutBindingInfo(id: processed, name: "", description: "",
                                           defaultBinding: "", currentBinding: "option+space")
        ]
        #expect(menu.dictationBinding == processed)
        var snap = UiSnapshot.idle()
        snap.phase = "locked"
        snap.recordingBinding = "transcribe"
        let data = try HandyJSON.encoder.encode(snap)
        window.hud.apply(snapshot: try HandyJSON.decoder.decode(UiSnapshot.self, from: data))
        #expect(menu.dictationBinding == "transcribe")
        window.settings?.postProcessEnabled = false
        for binding in [processed, "edit_selection"] {
            snap.recordingBinding = binding
            window.hud.apply(snapshot: snap)
            #expect(menu.dictationBinding == binding)
        }
        let event = try HandyJSON.decoder.decode(UiEvent.self, from: Data(#"{"type":"model_state_changed"}"#.utf8))
        #expect(event == .modelStateChanged)
    }

    @MainActor @Test func onboardingRequiresDownloadedSelection() async {
        let window = MainWindowModel()
        var model = ModelInfo(
            id: "tiny", name: "Tiny", description: "", filename: "", sizeMb: 75,
            isDownloaded: false, isDownloading: true, partialSize: 0, accuracyScore: 0, speedScore: 0,
            supportsTranslation: false, isRecommended: true, supportedLanguages: [],
            supportsLanguageSelection: false, isCustom: false, supportsStreaming: false,
            supportsLanguageDetection: false
        )
        let setup = window.onboarding
        var completions = 0
        func finish() async -> Bool {
            await setup.finishIfReady(window: window) {
                completions += 1
                return CompleteOnboardingResponse(ok: true, onboardingCompleted: true)
            }
        }
        setup.status = PermissionsStatus(accessibility: true, microphone: "authorized", onboardingCompleted: false)
        window.models = [model]
        window.settings = SettingsPayload(selectedModel: "tiny")
        #expect(await finish() == false)
        #expect(setup.choosingModel)
        #expect(!window.hasSelectedDownload)
        window.applyModelDownloadProgress(modelId: "tiny", progress: 0.5, status: "downloading")
        #expect(window.downloadState(for: model)?.progress == 0.5)
        window.applyModelDownloadProgress(modelId: "tiny", progress: 1, status: "completed")
        model.isDownloaded = true
        model.isDownloading = false
        window.models = [model]
        window.settings?.selectedModel = ""
        #expect(!window.hasSelectedDownload)
        #expect(await finish() == false)
        window.settings?.selectedModel = "tiny"
        #expect(window.hasSelectedDownload)
        setup.status?.accessibility = false
        #expect(await finish() == false)
        #expect(completions == 0)
        setup.status?.accessibility = true
        #expect(await finish())
        #expect(completions == 1)
    }

    @Test func localizedCaptureAndOnboarding() {
        #expect(ShortcutKeyFormatter.captureLabel("option+space", language: .ru) == "⌥ Пробел")
        #expect(ShortcutKeyFormatter.captureLabel("option+shift", language: .ru) == "⌥ ⇧")
        let t = L10n(language: .ru)
        for key in ["Add a modifier key", "Permissions", "Choose a Speech Model",
                    "Download a model and select it to start dictating.",
                    "The model download failed. Please try again.", "Could not select this speech model.",
                    "Could not finish setup. Please try again.", "Could not read permission status."] {
            #expect(t(key) != key)
        }
    }

    @Test func compactRelativeTime() {
        let now = Date(timeIntervalSince1970: 1_796_900_400)
        for (seconds, english, russian) in [
            (-20.0, "now", "сейчас"), (59, "now", "сейчас"), (120, "2m", "2м"),
            (840, "14m", "14м"), (7200, "2h", "2ч"), (259200, "3d", "3д"),
        ] {
            let date = now.addingTimeInterval(-seconds)
            #expect(CompactRelativeTime.format(date, relativeTo: now, language: .en) == english)
            #expect(CompactRelativeTime.format(date, relativeTo: now, language: .ru) == russian)
        }
    }

    @MainActor @Test func snapshotFixturesUseLiveViewModels() throws {
        let fixtures = try SnapshotFixtures(theme: "light")
        #expect(fixtures.window.appearance.colorScheme == .light)
        #expect(fixtures.window.appearance.appLanguage == .ru)
        #expect(fixtures.window.selectedModelName == "Parakeet V3")
        #expect(fixtures.window.models.count == 3)
        #expect(fixtures.window.history.count == 3)
        #expect(fixtures.window.hud.micRMS > 0)
        #expect(fixtures.window.voice.uiState.transcript.count == 3)
        #expect(fixtures.window.voice.uiState.pendingApprovals.count == 1)
        #expect(fixtures.window.voice.uiState.planItems.count == 2)
        #expect(fixtures.window.voice.currentDiagram != nil)
        #expect(fixtures.menu.activeProfileName == "Cursor")
        #expect(fixtures.menu.fetchesEnabled == false)
        #expect(fixtures.hudStates.map(\.hudContent) == [.recording, .live, .working, .voice, .secure, .notice])
        #expect(LaunchOptions.parse(["HandyUI", "--render-snapshots", "/tmp/rose"]).snapshotDirectory == "/tmp/rose")
    }

    @MainActor @Test func advancedSnapshotUsesPopulatedRussianSettings() throws {
        let fixtures = try SnapshotFixtures(theme: "dark")
        let settings = try #require(fixtures.advanced.settings)
        #expect(fixtures.window.appearance.appLanguage == .ru)
        #expect(!settings.vadEnabled)
        #expect(settings.vadBackend == "silero")
        #expect(settings.longFormChunking)
        #expect(settings.clipboardHandling == "copy_on_failure")
        #expect(settings.pasteMethod == "ctrl_v")
        #expect(settings.recordingRetentionPeriod == "preserve_limit")
        #expect(settings.historyLimit == 250)
        #expect(fixtures.advanced.historyLimitDraft == "250")
        #expect(settings.controlApiPort == 18423)
        #expect(fixtures.advanced.controlApiPortDraft == "18423")
    }

    @Test func paletteTokensResolveForEachAppearance() {
        let light = RosePalette(colorScheme: .light, reduceTransparency: false)
        let dark = RosePalette(colorScheme: .dark, reduceTransparency: false)
        #expect(light.rgb(.rose) == 0xC93B7D)
        #expect(dark.rgb(.rose) == 0xF28CBB)
        #expect(light.rgb(.roseDeep) == 0xB82E6F)
        #expect(dark.rgb(.roseDeep) == 0xDA5893)
        let environment = EnvironmentValues()
        func luminance(_ color: Color) -> Float {
            let ink = color.resolve(in: environment)
            return 0.2126 * ink.linearRed + 0.7152 * ink.linearGreen + 0.0722 * ink.linearBlue
        }
        let lightRoseText = RosePalette.color(light.rgb(.roseDeep))
        let darkRoseText = RosePalette.color(dark.rgb(.rose))
        #expect((luminance(light.backdropEnd) + 0.05) / (luminance(lightRoseText) + 0.05) >= 4.5)
        #expect((luminance(darkRoseText) + 0.05) / (luminance(dark.backdropEnd) + 0.05) >= 4.5)
        let opaque = RosePalette(colorScheme: .light, reduceTransparency: true)
        #expect(opaque.cardFill.resolve(in: EnvironmentValues()).opacity == 1)
        #expect(light.cardFill.resolve(in: EnvironmentValues()).opacity < 1)
    }

    @MainActor @Test func paletteAdaptsToTheSurface() {
        var light = EnvironmentValues()
        light.colorScheme = .light
        var dark = EnvironmentValues()
        dark.colorScheme = .dark
        for color in [RoseGlass.rose, RoseGlass.cyan, RoseGlass.moss, RoseGlass.amber, RoseGlass.deepRose] {
            let ink = color.resolve(in: light)
            let luminance = 0.2126 * ink.linearRed + 0.7152 * ink.linearGreen + 0.0722 * ink.linearBlue
            #expect(1.05 / (luminance + 0.05) >= 4.5)
            #expect(color.resolve(in: dark) != ink)
        }
    }
}
