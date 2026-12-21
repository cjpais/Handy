import Foundation
import Testing
@testable import HandyUI

@MainActor
@Suite("Menu bar controls")
struct MenuBarTests {
    @Test func staleReadCannotOverwriteNewSession() async throws {
        let gate = RefreshGate<Int>()
        let (started, ready) = AsyncStream<Void>.makeStream()
        var received: [Int] = []
        let old = Task {
            try await gate.refresh(fetch: {
                ready.yield()
                try await Task.sleep(for: .seconds(30))
                return 1
            }) { received.append($0) }
        }
        for await _ in started { break }
        gate.invalidate()
        try await gate.refresh(fetch: { 2 }) { received.append($0) }
        try await gate.refresh(fetch: { 3 }) { received.append($0) }
        do {
            try await old.value
            Issue.record("The invalidated read succeeded")
        } catch is CancellationError {}
        #expect(received == [2])
    }

    @Test func cachedSettingsRevalidateAfterChangesAndErrors() async {
        let window = MainWindowModel()
        window.connected = true
        window.windowVisible = true
        window.selectedSection = .automation
        var reads = 0
        for _ in 0..<3 {
            await window.refreshSettingsPage(.automation) {
                reads += 1
                return reads > 1
            }
        }
        #expect(reads == 2)
        window.invalidateSettingsPages()
        await window.refreshSettingsPage(.automation) {
            reads += 1
            return true
        }
        #expect(reads == 3)
    }

    @Test func pausedDictationPreservesSavedShortcutAndActiveRecording() throws {
        let window = MainWindowModel()
        let menu = MenuBarModel(window: window)
        let processed = "transcribe_with_post_process"
        window.settings = SettingsPayload(postProcessEnabled: true)
        window.settings?.bindings = [
            processed: ShortcutBindingInfo(id: processed, name: "", description: "",
                                           defaultBinding: "", currentBinding: "option+space")
        ]
        menu.status = try HandyJSON.decoder.decode(StatusResponse.self, from: Data("""
        {"version":"1","is_recording":false,"selected_model":"small",
         "post_process_enabled":true,"post_process_paused":true}
        """.utf8))
        #expect(menu.dictationBinding == "transcribe")
        #expect(menu.postProcessEnabled)
        var snapshot = UiSnapshot.idle()
        snapshot.phase = "recording"
        snapshot.recordingBinding = processed
        window.hud.apply(snapshot: snapshot)
        #expect(menu.dictationBinding == processed)
        window.hud.apply(snapshot: .idle())
        menu.status?.postProcessPaused = false
        #expect(menu.dictationBinding == processed)
        #expect(window.settings?.bindings?[processed]?.currentBinding == "option+space")
    }

    @Test func recentSearchMatchesRawTextAndKeepsTheDisplayVersion() throws {
        let menu = MenuBarModel(window: MainWindowModel())
        menu.history = try HandyJSON.decoder.decode([HistoryEntry].self, from: Data("""
        [{"id":2,"file_name":"","timestamp":2,"saved":false,"title":"",
          "transcription_text":"Новый текст","post_process_requested":false},
         {"id":1,"file_name":"","timestamp":1,"saved":false,"title":"",
          "transcription_text":"Привет","post_processed_text":"Здравствуйте!","post_process_requested":true}]
        """.utf8))
        menu.recentQuery = "  ПРИВЕТ "
        #expect(menu.matchingRecents.map(\.displayText) == ["Здравствуйте!"])
        menu.recentQuery = "здрав"
        #expect(menu.matchingRecents.map(\.id) == [1])
        menu.recentQuery = "   "
        #expect(menu.matchingRecents.map(\.id) == [2, 1])
    }
}
