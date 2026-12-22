import AppKit
import Testing
@testable import HandyUI

@MainActor
@Suite("Workspace navigation and history filters")
struct WorkspaceTests {
    @Test func recordingProtectsTheMeetingUntilItCanBeDismissed() {
        let model = MainWindowModel()
        model.applyWindowTarget("meetings")
        #expect(model.selectedSection == .meetings)
        model.meetings.captureState = .recording(Date())
        model.selectedSection = .models
        model.applyWindowTarget("history")
        #expect(model.navigationLocked)
        #expect(model.selectedSection == .meetings)
        model.meetings.captureState = .idle
        model.applyWindowTarget("history")
        #expect(model.selectedSection == .history)
        #expect(!model.navigationLocked)
    }

    @Test func unconfirmedSaveSurvivesQuitAndNavigationUntilDiscarded() {
        let app = NSApplication.shared
        let delegate = HandyAppDelegate(engine: Process(), options: LaunchOptions())
        let model = delegate.runtime.windowModel
        model.selectedSection = .meetings
        let recording = MeetingRecording(microphone: MeetingAudioTrack(), systemAudio: MeetingAudioTrack())
        model.meetings.captureState = .saveUnconfirmed(recording)
        model.selectedSection = .history
        #expect(model.selectedSection == .meetings)
        #expect(delegate.applicationShouldTerminate(app) == .terminateCancel)
        #expect(model.meetings.isBusy)
        model.meetings.releaseCapture()
        #expect(delegate.applicationShouldTerminate(app) == .terminateNow)
        model.selectedSection = .history
        #expect(model.selectedSection == .history)
    }

    @Test func filtersComposeWithSearchAndLiveUpdates() {
        let model = MainWindowModel()
        func entry(_ id: Int64, _ text: String) -> HistoryEntry {
            HistoryEntry(id: id, fileName: "recording.wav", timestamp: id, saved: id != 2, title: "",
                         transcriptionText: text, postProcessRequested: false, sourceName: "Meeting")
        }
        var failed = entry(2, "Call")
        failed.jobOutcome = HistoryJobStatus(state: "failed")
        let page = HistoryPage(entries: [entry(3, "Notes"), failed, entry(1, "Call")], hasMore: true, nextCursor: 1)
        model.applyHistoryPage(page, query: "", append: false)
        model.historyFilter = .meetings
        model.historyMeetingIDs = []
        #expect(!model.hasMoreFilteredHistory)
        model.historyMeetingIDs = [1]
        #expect(model.hasMoreFilteredHistory)
        model.historyFilter = .saved
        #expect(model.filteredHistory.map(\.id) == [3, 1])
        model.historyQuery = "call"
        #expect(model.filteredHistory.map(\.id) == [1])
        model.applyHistoryChange(.saved(1, false))
        #expect(model.filteredHistory.isEmpty)
        model.historyFilter = .failed
        #expect(model.filteredHistory.map(\.id) == [2])
        model.historyFilter = .meetings
        #expect(model.filteredHistory.map(\.id) == [1])
        model.historyFilter = .all
        #expect(model.filteredHistory.map(\.id) == [2, 1])
        #expect(model.historyNextCursor == 1)
    }

    @Test func menuLocalizesAndProtectsImport() throws {
        let app = NSApplication.shared
        let original = (app.mainMenu, app.windowsMenu, app.helpMenu)
        defer { (app.mainMenu, app.windowsMenu, app.helpMenu) = original }
        let model = MainWindowModel()
        model.connected = true
        model.settings = SettingsPayload(appLanguage: "en", privacyModeRamOnly: false)
        let menu = MainMenu(window: MainWindowController(model: model, client: ControlApiClient()))
        menu.install()
        let file = try #require(app.mainMenu?.item(withTitle: "File")?.submenu)
        let open = try #require(file.item(withTitle: "Import…"))
        #expect(open.keyEquivalent == "o")
        #expect(menu.validateMenuItem(open))
        model.settings?.privacyModeRamOnly = true
        #expect(!menu.validateMenuItem(open))
        let view = try #require(app.mainMenu?.item(withTitle: "View")?.submenu)
        #expect(view.item(withTitle: "Meetings")?.keyEquivalent == "4")
        #expect(view.item(withTitle: "Debug Mode")?.keyEquivalentModifierMask == [.command, .shift])
        let sidebar = try #require(view.item(withTitle: "Hide Sidebar"))
        model.sidebarCollapsed = true
        _ = menu.validateMenuItem(sidebar)
        #expect(sidebar.title == "Show Sidebar")
        model.settings?.appLanguage = "ru"
        menu.install()
        #expect(app.mainMenu?.item(withTitle: "Вид")?.submenu?.item(withTitle: "История")?.keyEquivalent == "2")
    }
}
