import Foundation
import Testing
@testable import HandyUI

@MainActor
@Suite("Menu bar controls")
struct MenuBarTests {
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
