import Testing
@testable import HandyUI

@MainActor
struct HistorySearchTests {
    @Test func latestQueryMatchesShortAndLongEntriesInPageOrder() async throws {
        let model = MainWindowModel()
        model.applyHistoryPage(
            page([
                entry(-1, text: "BETA in RAM"),
                entry(2, text: longTranscript + " alpha"),
                entry(1, text: longTranscript, processed: "beta")
            ]),
            query: "",
            append: false
        )

        model.historyQuery = "alpha"
        model.historyQuery = " beta "
        #expect(model.filteredHistory.map(\.id) == [-1])
        try await expectIDs([-1, 1], in: model)
    }

    @Test func pendingSearchUsesLatestHistoryChangesAndServerPage() async throws {
        let model = MainWindowModel()
        model.applyHistoryPage(
            page([
                entry(3, text: longTranscript + " alpha"),
                entry(2, text: longTranscript + " alpha"),
                entry(1, text: longTranscript)
            ]),
            query: "",
            append: false
        )

        model.historyQuery = "alpha"
        model.applyHistoryChange(.deleted([2]))
        model.applyHistoryChange(.upsert(entry(1, text: longTranscript + " alpha")))
        model.applyHistoryChange(.saved(1, true))
        try await expectIDs([3, 1], in: model)
        #expect(model.filteredHistory.last?.saved == true)

        model.historyQuery = "absent"
        model.invalidateHistory()
        #expect(model.filteredHistory.isEmpty)
        model.applyHistoryPage(page([entry(3, text: "server result")]), query: "absent", append: false)
        try await expectIDs([3], in: model)
        #expect(!model.historySearchPending)
    }

    @Test func changingRowsKeepsOtherMatchesVisibleWhileWaitingForServer() async throws {
        let model = MainWindowModel()
        model.applyHistoryPage(
            page([entry(2, text: longTranscript + " alpha"), entry(1, text: "alpha")]),
            query: "",
            append: false
        )
        model.historyQuery = "alpha"
        try await expectIDs([2, 1], in: model)

        model.applyHistoryChange(.saved(2, true))
        #expect(model.filteredHistory.map(\.id) == [2, 1])
        #expect(model.filteredHistory.first?.saved == true)
        model.applyHistoryChange(.deleted([1]))
        #expect(model.filteredHistory.map(\.id) == [2])
        model.applyHistoryChange(.upsert(entry(3, text: "beta")))
        #expect(model.filteredHistory.map(\.id) == [2])
        model.invalidateHistory()
        #expect(model.filteredHistory.map(\.id) == [2])
    }

    private let longTranscript = String(repeating: "Recorded text. ", count: 4096)

    private func entry(_ id: Int64, text: String, processed: String? = nil) -> HistoryEntry {
        HistoryEntry(
            id: id,
            fileName: "\(id).wav",
            timestamp: id,
            saved: false,
            title: "",
            transcriptionText: text,
            postProcessedText: processed,
            postProcessPrompt: nil,
            postProcessRequested: false
        )
    }

    private func page(_ entries: [HistoryEntry]) -> HistoryPage {
        HistoryPage(entries: entries, hasMore: false, nextCursor: nil)
    }

    private func expectIDs(_ ids: [Int64], in model: MainWindowModel) async throws {
        let deadline = ContinuousClock.now + .seconds(2)
        while model.filteredHistory.map(\.id) != ids, ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        #expect(model.filteredHistory.map(\.id) == ids)
    }
}
