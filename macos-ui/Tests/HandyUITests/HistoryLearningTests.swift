import Foundation
import Testing
@testable import HandyUI

@Suite("History correction and model comparison")
struct HistoryLearningTests {
    private let entry = HistoryEntry(
        id: 9, fileName: "sample.wav", timestamp: 4, saved: false, title: "",
        transcriptionText: "Hand tea, hand teas, and red is.", postProcessedText: nil,
        postProcessPrompt: nil, postProcessRequested: false, sourceName: nil,
        language: "en", languageSource: nil
    )

    @Test func learningIsDisabledForRamHistoryAndWhileRamOnlyIsActive() {
        #expect(entry.canLearnCorrection(ramOnly: false))
        #expect(!entry.canLearnCorrection(ramOnly: true))
        var privateEntry = entry
        privateEntry.id = -1
        #expect(!privateEntry.canLearnCorrection(ramOnly: false))
    }

    @Test func suggestionsUseDistinctEarlierConfirmationsAndScope() {
        func record(_ id: Int64, _ phrase: String, _ project: String? = nil) -> HistoryLearnedCorrection {
            HistoryLearnedCorrection(
                id: "\(id)-\(phrase)", project: project, mistaken: phrase, corrected: "Handy",
                target: .observation, historyID: id, historyTimestamp: 4
            )
        }
        let records = [
            record(1, "hand tea"), record(1, "hand tea"), record(2, "HAND TEA"),
            record(9, "hand tea"), record(4, "red is"), record(3, "red is", "/Repos/One"),
        ]
        let result = HistoryCorrectionSuggestion.matching(records, entry: entry, project: nil)
        #expect(result == [.init(mistaken: "Hand tea", corrected: "Handy", count: 2)])
        #expect(HistoryCorrectionSuggestion.matching(records, entry: entry, project: "/Repos/One").isEmpty)
        var nonMatch = entry
        nonMatch.transcriptionText = "hand teas"
        #expect(HistoryCorrectionSuggestion.matching(records, entry: nonMatch, project: nil).isEmpty)
    }

    @Test func wordErrorRateCountsEditsAndNormalizesCaseAndPunctuation() {
        #expect(HistoryModelComparison.wordErrorRate(reference: "Привет, мир!", hypothesis: "привет мир", language: "ru") == 0)
        #expect(HistoryModelComparison.wordErrorRate(reference: "one two three four", hypothesis: "two five four six", language: "en") == 0.75)
        #expect(HistoryModelComparison.wordErrorRate(reference: "one", hypothesis: "one two three", language: "en") == 2)
        #expect(HistoryModelComparison.wordErrorRate(reference: "one", hypothesis: "", language: "en") == 1)
        #expect(HistoryModelComparison.wordErrorRate(reference: "!", hypothesis: "one", language: "en") == nil)
    }

    @Test func recommendationRespectsLanguageAccuracyAndInferenceTime() {
        func model(_ id: String, _ language: String, _ accuracy: Float) -> ModelInfo {
            ModelInfo(
                id: id, name: id, description: "", filename: "", sizeMb: 1, isDownloaded: true,
                isDownloading: false, partialSize: 0, accuracyScore: accuracy, speedScore: 0,
                supportsTranslation: false, isRecommended: false, supportedLanguages: [language],
                supportsLanguageSelection: true, isCustom: false, supportsStreaming: false,
                supportsLanguageDetection: false
            )
        }
        let fast = model("fast", "ru", 0.6)
        let accurate = model("accurate", "ru", 0.9)
        let other = model("unsupported", "en", 1)
        func result(_ id: String, _ latency: UInt64) -> HistoryModelResult {
            .init(model: id, audioSeconds: 2, loadMilliseconds: 800, inferenceMilliseconds: latency, text: "пример")
        }
        let unscored: [(ModelInfo, HistoryModelResult, Double?)] = [
            (fast, result("fast", 100), nil), (accurate, result("accurate", 500), nil),
            (other, result("unsupported", 10), nil),
        ]
        #expect(HistoryModelComparison.ordered(unscored, language: "ru-RU").map(\.id) == ["accurate", "fast"])
        #expect(HistoryModelComparison.ordered([
            (fast, result("fast", 100), 0.1), (accurate, result("accurate", 500), 0.2),
        ], language: "ru").map(\.id) == ["fast", "accurate"])
        #expect(HistoryModelComparison.ordered([
            (accurate, result("accurate", 500), 0.1), (fast, result("fast", 100), 0.1),
        ], language: "ru").map(\.id) == ["fast", "accurate"])
        #expect(result("fast", 100).realTimeFactor == 0.05)
    }

    @MainActor
    @Test func localCommandPassesExplicitFlagsAndReadsJSON() async throws {
        try await withExecutable(#"""
            [ "$1" = "--transcribe-file=/recording with spaces.wav" ] &&
            [ "$2" = "--model=small" ] && [ "$3" = "--json" ] &&
            [ "$4" = "--local-only" ] && [ "$5" = "--language=ru" ] || exit 2
            printf '%s\n' 'engine diagnostic' >&2
            printf '%s\n' '{"model":"small","audio_secs":2,"load_ms":840,"best_ms":200,"text":"пример"}'
            """#) { engine in
            let result = try await HistoryModelComparison.run(
                engine: engine, recording: "/recording with spaces.wav", model: "small", language: "ru"
            )
            #expect(result.text == "пример")
            #expect(result.realTimeFactor == 0.1)
        }
    }

    @MainActor
    @Test func cancellingTerminatesTheRunningCommand() async throws {
        try await withExecutable(#"""
            printf '%s' started > "${0}.started"
            exec /bin/sleep 30
            """#) { engine in
            let task = Task {
                try await HistoryModelComparison.run(engine: engine, recording: "/sample.wav", model: "small", language: "en")
            }
            defer { task.cancel() }
            let marker = engine.path + ".started"
            for _ in 0..<200 {
                if FileManager.default.fileExists(atPath: marker) { break }
                try await Task.sleep(for: .milliseconds(10))
            }
            try #require(FileManager.default.fileExists(atPath: marker))
            task.cancel()
            await #expect(throws: CancellationError.self) { try await task.value }
        }
    }

    @MainActor
    private func withExecutable(_ script: String, run: (URL) async throws -> Void) async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: directory) }
        let engine = directory.appendingPathComponent("fixture-engine")
        try ("#!/bin/sh\n" + script).write(to: engine, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: engine.path)
        try await run(engine)
    }
}
