import AppKit
import Foundation
import Testing
@testable import HandyUI

@Suite("Window routing, launch options, and IPC discovery")
struct MainWindowTests {
    private let decoder = HandyJSON.decoder

    @Test func decodesWindowEventsAndPendingRequest() throws {
        let envelope = try decoder.decode(
            UiEventEnvelope.self,
            from: Data(
                #"{"instance_id":"abc","revision":5,"generation":0,"event":{"type":"open_window","id":9,"target":"voice-canvas"}}"#
                    .utf8
            )
        )
        #expect(envelope.event == .openWindow(id: 9, target: "voice-canvas"))

        let progress = try decoder.decode(
            UiEvent.self,
            from: Data(
                #"{"type":"model_download_progress","model_id":"small","progress":0.42,"status":"downloading"}"#.utf8
            )
        )
        let roundTripped = try decoder.decode(UiEvent.self, from: try HandyJSON.encoder.encode(progress))
        #expect(roundTripped == progress)

        let snapshot = try decoder.decode(
            UiSnapshot.self,
            from: Data(
                """
                {"instance_id":"a","revision":4,"generation":1,"phase":"idle","notice_cleared":true,
                 "secure_input":false,"tts_speaking":false,"voice_active":false,"voice_mode":"off",
                 "voice_paused":false,"voice_speaking":false,"hermes_pending_count":0,
                 "pending_window_request":{"id":17,"target":"models"}}
                """.utf8
            )
        )
        #expect(snapshot.pendingWindowRequest == WindowRequest(id: 17, target: "models"))
        #expect(UiSnapshot.idle().pendingWindowRequest == nil)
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
        let hidden = try decoder.decode(
            SettingsPayload.self,
            from: Data(#"{"start_hidden":true,"show_tray_icon":false}"#.utf8)
        )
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
        let saved = ControlDiscovery(
            url: "http://127.0.0.1:12345",
            token: String(repeating: "a", count: 64),
            pid: 123,
            version: "1"
        )
        let data = try HandyJSON.encoder.encode(saved)
        #expect(try ControlApiClient.decodeDiscovery(data, enginePID: 123) == saved)
        #expect(throws: ControlApiError.invalidDiscovery) {
            try ControlApiClient.decodeDiscovery(data, enginePID: 124)
        }
    }

    @Test @MainActor func routerOpensAndAcksPendingAndLiveWindowRequests() async {
        var opened: [String] = []
        var acked: [UInt64] = []
        let router = WindowRequestRouter(
            open: { opened.append($0) },
            ack: { acked.append($0) }
        )

        var snapshot = UiSnapshot.idle(instanceId: "one")
        snapshot.pendingWindowRequest = WindowRequest(id: 11, target: "history")
        await router.handlePending(in: snapshot)?.value
        await router.handle(event: .openWindow(id: 23, target: "models"))?.value
        #expect(router.handlePending(in: UiSnapshot.idle(instanceId: "two")) == nil)
        #expect(router.handle(event: .historyChanged(id: 42, deleted: [])) == nil)
        #expect(opened == ["history", "models"])
        #expect(acked == [11, 23])
    }

    @Test func resolvesBackendTargetsToSidebarSections() {
        #expect(MainWindowSection.resolve(target: "settings") == .general)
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

@Suite("Settings, audio devices, shortcuts, and history pagination")
struct MainWindowSettingsTests {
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
        settings.selectedMicrophone = "MacBook Pro Microphone"
        settings.overlayStyle = "live"
        let next = patch.applying(to: settings)
        #expect(next.selectedMicrophone == nil)
        #expect(next.alwaysOnMicrophone == true)
        #expect(next.showTrayIcon == false)
        #expect(next.overlayStyle == "live")
    }

    @Test func nativeEditorStatusAndNestedSettingsPatch() throws {
        let running = try HandyJSON.decoder.decode(
            NativeEditorStatus.self,
            from: Data(
                """
                {"native_editor_enabled":true,"compat_port":61966,"compat_running":true,
                 "service_running":true,"bound_port":61967,
                 "editor":{"prompt_backend":"opencode","post_process_backend":"local"}}
                """.utf8
            )
        )
        #expect(running.displayPort == 61967)
        #expect(running.badgeText == "Running on :61967")
        #expect(running.backendName == "opencode")

        let disabled = NativeEditorStatus()
        #expect(disabled.badgeText == "Disabled")
        #expect(disabled.backendName == nil)

        let patch = JSONSettingsPatch([
            "post_process_models": .object(["custom": .string("llama3")]),
            "native_editor_compat_port": .int(62000),
        ])
        let data = try HandyJSON.encoder.encode(patch)
        let object = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        #expect((object?["post_process_models"] as? [String: String])?["custom"] == "llama3")
        #expect(object?["native_editor_compat_port"] as? Int == 62000)
    }

    @Test @MainActor func audioDevicePickersPersistDeviceNamesAndResolveLegacyIndices() {
        let enumerated = [
            AudioDeviceInfo(index: "default", name: "Default", isDefault: true),
            AudioDeviceInfo(index: "BuiltInMicrophoneDevice", name: "MacBook Pro Microphone", isDefault: false),
            AudioDeviceInfo(index: "0", name: "Studio USB Mic", isDefault: false),
            AudioDeviceInfo(index: "1", name: "Studio USB Mic", isDefault: false),
            AudioDeviceInfo(index: "uid-default", name: "Default", isDefault: false),
            AudioDeviceInfo(index: "uid-space", name: " AirPods ", isDefault: false),
        ]
        #expect(enumerated[0].selection == .systemDefault)
        #expect(enumerated[1].selection == .named("MacBook Pro Microphone"))
        #expect(AudioDeviceSelection.systemDefault.patchValue == .null)
        #expect(AudioDeviceSelection.named(" AirPods ").patchValue == .string(" AirPods "))

        // System default vs exact physical names (including a device literally named "Default" or padded with spaces).
        #expect(AudioDeviceSelection.resolve(nil, in: enumerated) == .systemDefault)
        #expect(AudioDeviceSelection.resolve("Default", in: enumerated) == .named("Default"))
        #expect(AudioDeviceSelection.resolve(" AirPods ", in: enumerated) == .named(" AirPods "))
        // Legacy saved CoreAudio UID / picker index resolves to the attached device's name.
        #expect(AudioDeviceSelection.resolve("BuiltInMicrophoneDevice", in: enumerated) == .named("MacBook Pro Microphone"))

        let options = GeneralSettingsView.deviceOptions(
            enumerated,
            selected: "Unplugged AirPods",
            defaultLabel: "Default"
        )
        #expect(options.map(\.selection) == [
            .systemDefault,
            .named("MacBook Pro Microphone"),
            .named("Studio USB Mic"),
            .named("Default"),
            .named(" AirPods "),
            .named("Unplugged AirPods"),
        ])

        let window = MainWindowModel()
        let menu = MenuBarModel(window: window)
        window.audioDevices = AudioDevicesResponse(
            microphones: enumerated,
            outputDevices: [],
            selectedMicrophone: "default",
            selectedOutputDevice: "default",
            clamshellMicrophone: "default",
            selectedChannel: nil,
            channels: nil
        )
        window.settings = SettingsPayload(selectedMicrophone: nil)
        #expect(menu.selectedMicrophone == .systemDefault)
        window.settings = SettingsPayload(selectedMicrophone: "BuiltInMicrophoneDevice")
        #expect(menu.selectedMicrophone == .named("MacBook Pro Microphone"))
    }

    @Test func historyPathEncodesCursorAndSpecialQueryCharacters() {
        #expect(ControlApiClient.historyPath(limit: 50) == "/v1/history?limit=50")
        #expect(
            ControlApiClient.historyPath(limit: 50, cursor: 42, query: "  C++ & foo=bar  ")
                == "/v1/history?limit=50&cursor=42&q=C%2B%2B%20%26%20foo%3Dbar"
        )
        #expect(ControlApiClient.historyPath(limit: 50, cursor: nil, query: "   ") == "/v1/history?limit=50")
    }

    @Test func historyEventsPreserveSignedIDsAndLegacyInvalidation() throws {
        let decoder = HandyJSON.decoder
        let updates: [(String, UiEvent)] = [
            (#"{"type":"history_changed","id":-5}"#, .historyChanged(id: -5, deleted: [])),
            (#"{"type":"history_changed","deleted":[-2,4]}"#, .historyChanged(id: nil, deleted: [-2, 4])),
            (#"{"type":"history_changed"}"#, .historyChanged(id: nil, deleted: []))
        ]
        for (json, event) in updates {
            #expect(try decoder.decode(UiEvent.self, from: Data(json.utf8)) == event)
            #expect(try decoder.decode(UiEvent.self, from: JSONEncoder().encode(event)) == event)
        }
    }

    @Test @MainActor func historyPaginationAppendsUniqueEntriesAndResetsOnRefresh() {
        func entry(_ id: Int64, text: String) -> HistoryEntry {
            HistoryEntry(
                id: id,
                fileName: "\(id).wav",
                timestamp: id,
                saved: false,
                title: "Entry \(id)",
                transcriptionText: text,
                postProcessedText: nil,
                postProcessPrompt: nil,
                postProcessRequested: false,
                sourceName: nil,
                language: "en",
                languageSource: "selected"
            )
        }

        let model = MainWindowModel()
        model.applyHistoryPage(
            HistoryPage(entries: [entry(10, text: "alpha"), entry(9, text: "beta")], hasMore: true, nextCursor: 9),
            query: "",
            append: false
        )
        #expect(model.history.map(\.id) == [10, 9])
        #expect(model.historyHasMore)
        #expect(model.historyNextCursor == 9)

        model.applyHistoryPage(
            HistoryPage(entries: [entry(9, text: "beta"), entry(8, text: "gamma")], hasMore: false, nextCursor: nil),
            query: "",
            append: true
        )
        #expect(model.history.map(\.id) == [10, 9, 8])
        #expect(!model.historyHasMore)
        #expect(model.historyNextCursor == nil)

        // While a new search query is pending server refresh, local filtering gives immediate feedback;
        // once the server page for that query arrives, server results are displayed verbatim.
        model.historyQuery = "gamma"
        #expect(model.filteredHistory.map(\.id) == [8])
        model.applyHistoryPage(
            HistoryPage(entries: [entry(2, text: "older gamma")], hasMore: true, nextCursor: 2),
            query: "gamma",
            append: false
        )
        #expect(model.filteredHistory.map(\.id) == [2])
        #expect(model.historyHasMore)
        model.applyHistoryChange(.upsert(entry(2, text: "different")))
        #expect(model.filteredHistory.isEmpty)
        #expect(model.historyNextCursor == 2)
        model.applyHistoryChange(.upsert(entry(1, text: "gamma")))
        #expect(model.filteredHistory.isEmpty)
        model.applyHistoryChange(.upsert(entry(9, text: "gamma")))
        #expect(model.filteredHistory.map(\.id) == [9])

        model.historyQuery = "ALPHA"
        #expect(model.filteredHistory.map(\.id) == [10])
        #expect(!model.historyHasMore)
        model.historyQuery = ""
        #expect(model.filteredHistory.map(\.id) == [10, 9, 8, 2, 1])
        #expect(!model.historyNeedsRefresh)
        model.historyScrollID = 9
        model.applyHistoryChange(.upsert(entry(-1, text: "ram")))
        model.applyHistoryChange(.upsert(entry(-2, text: "new ram")))
        model.applyHistoryChange(.upsert(entry(11, text: "disk")))
        model.applyHistoryChange(.saved(9, true))
        model.applyHistoryChange(.deleted([-1, 8]))
        #expect(model.history.map(\.id) == [-2, 11, 10, 9, 2, 1])
        #expect(model.history.first(where: { $0.id == 9 })?.saved == true)
        #expect(model.historyScrollID == 9)
        model.historyQuery = "ram"
        #expect(model.historyScrollID == nil)
        model.historyQuery = ""
        model.invalidateHistory()
        #expect(model.historyNeedsRefresh)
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
