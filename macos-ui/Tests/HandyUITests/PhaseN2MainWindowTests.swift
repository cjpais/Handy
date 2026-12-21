import AppKit
import Foundation
import Testing
@testable import HandyUI

@Suite("Phase N2 window requests, events, and discovery")
struct PhaseN2MainWindowTests {
    private let decoder = HandyJSON.decoder

    // MARK: - New UiEvent variants

    @Test func decodesOpenWindowEventAndEnvelope() throws {
        let event = try decoder.decode(
            UiEvent.self,
            from: Data(#"{"type":"open_window","id":42,"target":"history"}"#.utf8)
        )
        guard case .openWindow(let id, let target) = event else {
            Issue.record("expected open_window")
            return
        }
        #expect(id == 42)
        #expect(target == "history")

        let envelope = try decoder.decode(
            UiEventEnvelope.self,
            from: Data(
                """
                {"instance_id":"abc","revision":5,"generation":0,"event":{"type":"open_window","id":9,"target":"voice-canvas"}}
                """.utf8
            )
        )
        #expect(envelope.revision == 5)
        guard case .openWindow(let envelopeId, let envelopeTarget) = envelope.event else {
            Issue.record("expected open_window envelope")
            return
        }
        #expect(envelopeId == 9)
        #expect(envelopeTarget == "voice-canvas")
    }

    @Test func decodesHistoryNoticesAndVoiceUiChangedEvents() throws {
        let history = try decoder.decode(UiEvent.self, from: Data(#"{"type":"history_changed"}"#.utf8))
        #expect(history == .historyChanged)

        let notices = try decoder.decode(UiEvent.self, from: Data(#"{"type":"notices_changed"}"#.utf8))
        #expect(notices == .noticesChanged)

        let voiceUi = try decoder.decode(UiEvent.self, from: Data(#"{"type":"voice_ui_changed"}"#.utf8))
        #expect(voiceUi == .voiceUiChanged)
    }

    @Test func decodesModelDownloadProgressEvent() throws {
        let event = try decoder.decode(
            UiEvent.self,
            from: Data(
                #"{"type":"model_download_progress","model_id":"small","progress":0.42,"status":"downloading"}"#.utf8
            )
        )
        guard case .modelDownloadProgress(let modelId, let progress, let status) = event else {
            Issue.record("expected model_download_progress")
            return
        }
        #expect(modelId == "small")
        #expect(abs(progress - 0.42) < 0.0001)
        #expect(status == "downloading")
        #expect(event.typeName == "model_download_progress")

        let encoded = try HandyJSON.encoder.encode(event)
        let roundTripped = try decoder.decode(UiEvent.self, from: encoded)
        #expect(roundTripped == event)
    }

    // MARK: - pending_window_request

    @Test func decodesPendingWindowRequestFromSnapshot() throws {
        let json = """
        {
          "instance_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          "revision": 4,
          "generation": 1,
          "phase": "idle",
          "notice_cleared": true,
          "secure_input": false,
          "tts_speaking": false,
          "voice_active": false,
          "voice_mode": "off",
          "voice_paused": false,
          "voice_speaking": false,
          "hermes_pending_count": 0,
          "pending_window_request": {"id": 17, "target": "models"}
        }
        """
        let snapshot = try decoder.decode(UiSnapshot.self, from: Data(json.utf8))
        #expect(snapshot.pendingWindowRequest == WindowRequest(id: 17, target: "models"))
    }

    @Test func snapshotWithoutPendingWindowRequestDecodesAsNil() throws {
        let json = """
        {
          "instance_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          "revision": 1,
          "generation": 0,
          "phase": "idle",
          "notice_cleared": true,
          "secure_input": false,
          "tts_speaking": false,
          "voice_active": false,
          "voice_mode": "off",
          "voice_paused": false,
          "voice_speaking": false,
          "hermes_pending_count": 0
        }
        """
        let snapshot = try decoder.decode(UiSnapshot.self, from: Data(json.utf8))
        #expect(snapshot.pendingWindowRequest == nil)
        #expect(UiSnapshot.idle().pendingWindowRequest == nil)
    }

    @Test func decodesUIDiscoveryWithoutMCPURL() throws {
        let json = """
        {"url":"http://127.0.0.1:54321","token":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","pid":42,"version":"0.7.0"}
        """
        let discovery = try decoder.decode(ControlDiscovery.self, from: Data(json.utf8))
        #expect(discovery.url == "http://127.0.0.1:54321")
        #expect(discovery.pid == 42)
        #expect(discovery.version == "0.7.0")
    }

    @Test func launchOverridesDoNotHideOnboardingOrChangePreferences() throws {
        let options = LaunchOptions.parse(["HandyUI", "-psn_0_1234", "--start-hidden", "--no-tray", "--debug"])
        #expect(options.engineArguments == ["--start-hidden", "--no-tray", "--debug"])
        let settings = SettingsPayload(startHidden: false, showTrayIcon: true)
        #expect(!options.showWindow(settings: settings, needsOnboarding: false))
        #expect(options.showWindow(settings: settings, needsOnboarding: true))
        #expect(!options.showMenuBar(settings: settings))

        let normal = LaunchOptions.parse(["HandyUI"])
        #expect(normal.showWindow(settings: settings, needsOnboarding: false))
        #expect(normal.showMenuBar(settings: settings))
        let hidden = try HandyJSON.decoder.decode(SettingsPayload.self, from: Data(
            #"{"start_hidden":true,"show_tray_icon":false}"#.utf8
        ))
        #expect(!normal.showWindow(settings: hidden, needsOnboarding: false))
        #expect(normal.showWindow(settings: hidden, needsOnboarding: true))
        #expect(!normal.showMenuBar(settings: hidden))
    }

    @Test func forwardsFilePathsAndDistinguishesCommandsThatMayStartRecording() {
        let arguments = ["--transcribe-file", "/tmp/a b.wav", "--model", "small", "--json"]
        let options = LaunchOptions.parse(["HandyUI"] + arguments)
        #expect(options.engineArguments == arguments)
        #expect(options.headless)
        #expect(!options.execEngine)
        #expect(LaunchOptions.parse(["HandyUI", "--cancel"]).headless)
        let mcp = LaunchOptions.parse(["HandyUI", "mcp-stdio"])
        #expect(mcp.execEngine)
        #expect(mcp.headless)
        #expect(!LaunchOptions.parse(["HandyUI", "--transcribe-file", "mcp-stdio"]).execEngine)
        #expect(!LaunchOptions.parse(["HandyUI", "--toggle-transcription"]).headless)
    }

    @Test func discoveryUsesOnlyPrivateIPCForThisChild() throws {
        let path = ControlApiClient.discoveryPath(
            environment: ["HANDY_CONTROL_API_DISCOVERY": "/tmp/public.json"], home: "/Users/example"
        )
        #expect(path == "/Users/example/Library/Application Support/com.pais.handy/ui_ipc.json")
        let saved = ControlDiscovery(url: "http://127.0.0.1:12345", token: String(repeating: "a", count: 64),
                                     pid: 123, version: "1")
        let data = try HandyJSON.encoder.encode(saved)
        #expect(try ControlApiClient.decodeDiscovery(data, enginePID: 123) == saved)
        #expect(throws: ControlApiError.invalidDiscovery) {
            try ControlApiClient.decodeDiscovery(data, enginePID: 124)
        }
    }

    // MARK: - WindowRequestRouter ack flow

    @Test @MainActor func routerOpensAndAcksPendingWindowRequest() async {
        var opened: [String] = []
        var acked: [UInt64] = []
        let router = WindowRequestRouter(
            open: { opened.append($0) },
            ack: { acked.append($0) }
        )

        var snapshot = UiSnapshot.idle(instanceId: "one")
        snapshot.pendingWindowRequest = WindowRequest(id: 11, target: "history")
        let task = router.handlePending(in: snapshot)
        #expect(task != nil)
        await task?.value
        #expect(opened == ["history"])
        #expect(acked == [11])

        let none = router.handlePending(in: UiSnapshot.idle(instanceId: "two"))
        #expect(none == nil)
        #expect(opened == ["history"])
        #expect(acked == [11])
    }

    @Test @MainActor func routerRoutesOpenWindowEventThroughSameAckPath() async {
        var opened: [String] = []
        var acked: [UInt64] = []
        let router = WindowRequestRouter(
            open: { opened.append($0) },
            ack: { acked.append($0) }
        )

        let task = router.handle(event: .openWindow(id: 23, target: "models"))
        await task?.value
        #expect(opened == ["models"])
        #expect(acked == [23])

        #expect(router.handle(event: .historyChanged) == nil)
        #expect(opened == ["models"])
        #expect(acked == [23])
    }

    @Test func resolvesBackendTargetsToSidebarSections() {
        #expect(MainWindowSection.resolve(target: "settings") == .general)
        #expect(MainWindowSection.resolve(target: "general") == .general)
        #expect(MainWindowSection.resolve(target: "onboarding") == .general)
        #expect(MainWindowSection.resolve(target: "history") == .history)
        #expect(MainWindowSection.resolve(target: "models") == .models)
        #expect(MainWindowSection.resolve(target: "post-processing") == .postProcessing)
        #expect(MainWindowSection.resolve(target: "automation") == .automation)
        #expect(MainWindowSection.resolve(target: "voice-canvas") == .voiceMode)
        #expect(MainWindowSection.resolve(target: "advanced") == .advanced)
        #expect(MainWindowSection.resolve(target: "debug") == .debug)
        #expect(MainWindowSection.resolve(target: "about") == .about)
        #expect(MainWindowSection.resolve(target: "unknown-target") == .general)
        #expect(MainWindowSection.resolve(target: "onboarding") == .general)

        #expect(
            MainWindowSection.allCases.map(\.title) == [
                "General",
                "History",
                "Models",
                "Post-Processing",
                "Automation",
                "Voice Studio",
                "Advanced",
                "Debug",
                "About",
            ]
        )
    }

    @Test @MainActor func onboardingTargetPresentsPermissionsSheet() {
        let model = MainWindowModel()
        model.applyWindowTarget("onboarding")
        #expect(model.selectedSection == .general)
        #expect(model.showPermissionsOnboarding)

        model.showPermissionsOnboarding = false
        model.applyWindowTarget("settings")
        #expect(model.selectedSection == .general)
        #expect(!model.showPermissionsOnboarding)
    }
}

@Suite("Settings patch and shortcut formatting")
struct PhaseN2SettingsTests {
    @Test func settingsPatchEncodesNullAndAppliesOptimistically() throws {
        let patch = SettingsPatch([
            "selected_microphone": .null,
            "always_on_microphone": .bool(true),
            "show_tray_icon": .bool(false),
        ])
        let data = try HandyJSON.encoder.encode(patch)
        let object = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        #expect(object?["selected_microphone"] is NSNull)
        #expect(object?["always_on_microphone"] as? Bool == true)
        #expect(object?["show_tray_icon"] as? Bool == false)

        var settings = SettingsPayload()
        settings.selectedMicrophone = "mic-2"
        settings.overlayStyle = "live"
        let next = patch.applying(to: settings)
        #expect(next.selectedMicrophone == nil)
        #expect(next.alwaysOnMicrophone == true)
        #expect(next.showTrayIcon == false)
        #expect(next.overlayStyle == "live")
    }

    @Test func formatsShortcutBindingsForNativeKeyCapture() {
        #expect(ShortcutKeyFormatter.binding(modifiers: [.option], keyCode: 49) == "option+space")
        #expect(ShortcutKeyFormatter.binding(modifiers: [.command, .shift], keyCode: 40) == "shift+command+k")
        #expect(ShortcutKeyFormatter.binding(modifiers: [.control], keyCode: 8) == "ctrl+c")
        #expect(ShortcutKeyFormatter.binding(modifiers: [], keyCode: 0) == nil)
        #expect(ShortcutKeyFormatter.binding(modifiers: [], keyCode: 122) == "f1")
        #expect(ShortcutKeyFormatter.preview(modifiers: [.option, .shift]) == "option+shift")
        #expect(ShortcutKeyFormatter.preview(modifiers: []) == nil)
        #expect(ShortcutKeyFormatter.displayName(for: "option+space") == "⌥ Space")
        #expect(ShortcutKeyFormatter.displayName(for: "command+shift+k") == "⌘ ⇧ K")
        #expect(ShortcutKeyFormatter.displayName(for: "shift+command+k") == "⇧ ⌘ K")
        #expect(ShortcutKeyFormatter.displayName(for: "option+shift+space") == "⌥ ⇧ Space")
        #expect(ShortcutKeyFormatter.displayName(for: "") == "Not Set")
    }

    @Test @MainActor func modelDownloadProgressUpdatesAndClears() {
        let model = MainWindowModel()
        model.applyModelDownloadProgress(modelId: "small", progress: 0.5, status: "downloading")
        #expect(model.downloadProgress["small"]?.progress == 0.5)
        #expect(model.downloadProgress["small"]?.status == "downloading")

        model.applyModelDownloadProgress(modelId: "small", progress: 1.0, status: "completed")
        #expect(model.downloadProgress["small"] == nil)
    }
}
