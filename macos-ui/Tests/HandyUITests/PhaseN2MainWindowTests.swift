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
        #expect(discovery.mcpUrl == "")
        #expect(discovery.pid == 42)
        #expect(discovery.version == "0.7.0")
    }

    // MARK: - --ui-discovery CLI parsing

    @Test func parsesUIDiscoverySeparatedAndEqualsForms() {
        let separated = LaunchOptions.parse([
            "HandyUI",
            "--ui-discovery",
            "/tmp/handy-ui-ipc.json",
            "--no-menubar",
            "--ready-file",
            "/tmp/ready",
        ])
        #expect(separated.uiDiscovery == "/tmp/handy-ui-ipc.json")
        #expect(!separated.showMenuBar)
        #expect(separated.readyFile == "/tmp/ready")

        let equals = LaunchOptions.parse([
            "HandyUI",
            "--ui-discovery=/tmp/other-ui-ipc.json",
        ])
        #expect(equals.uiDiscovery == "/tmp/other-ui-ipc.json")
        #expect(equals.showMenuBar)
        #expect(equals.readyFile == nil)

        let emptyEquals = LaunchOptions.parse(["HandyUI", "--ui-discovery="])
        #expect(emptyEquals.uiDiscovery == nil)

        let defaults = LaunchOptions.parse(["HandyUI"])
        #expect(defaults.uiDiscovery == nil)
        #expect(defaults.showMenuBar)
        #expect(defaults.readyFile == nil)
    }

    @Test func discoveryCandidatesPreferCLIThenEnvThenUIIPCThenControlAPI() {
        let home = "/Users/example"
        let cli = ControlApiClient.discoveryCandidates(
            cliPath: "/tmp/cli.json",
            environment: ["HANDY_UI_IPC_DISCOVERY": "/tmp/env.json"],
            home: home
        )
        #expect(cli == ["/tmp/cli.json"])

        let env = ControlApiClient.discoveryCandidates(
            cliPath: nil,
            environment: ["HANDY_UI_IPC_DISCOVERY": "/tmp/env.json"],
            home: home
        )
        #expect(env == ["/tmp/env.json"])

        let defaults = ControlApiClient.discoveryCandidates(
            cliPath: nil,
            environment: [:],
            home: home
        )
        #expect(defaults.count == 2)
        #expect(defaults[0].hasSuffix("Library/Application Support/com.pais.handy/ui_ipc.json"))
        #expect(defaults[1].hasSuffix("Library/Application Support/com.pais.handy/control_api.json"))

        let legacy = ControlApiClient.discoveryCandidates(
            cliPath: nil,
            environment: ["HANDY_CONTROL_API_DISCOVERY": "/tmp/legacy.json"],
            home: home
        )
        #expect(legacy.count == 2)
        #expect(legacy[0].hasSuffix("Library/Application Support/com.pais.handy/ui_ipc.json"))
        #expect(legacy[1] == "/tmp/legacy.json")

        let emptyCLI = ControlApiClient.discoveryCandidates(
            cliPath: "",
            environment: ["HANDY_UI_IPC_DISCOVERY": "/tmp/env.json"],
            home: home
        )
        #expect(emptyCLI == ["/tmp/env.json"])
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
            "hud_renderer": .string("native_hud"),
        ])
        let data = try HandyJSON.encoder.encode(patch)
        let object = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        #expect(object?["selected_microphone"] is NSNull)
        #expect(object?["always_on_microphone"] as? Bool == true)
        #expect(object?["hud_renderer"] as? String == "native_hud")

        var settings = SettingsPayload()
        settings.selectedMicrophone = "mic-2"
        settings.overlayStyle = "live"
        let next = patch.applying(to: settings)
        #expect(next.selectedMicrophone == nil)
        #expect(next.alwaysOnMicrophone == true)
        #expect(next.hudRenderer == "native_hud")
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
