import Foundation
import NaturalLanguage

struct HistoryModelResult: Decodable, Sendable {
    let model: String
    let audioSeconds: Double
    let loadMilliseconds: UInt64
    let inferenceMilliseconds: UInt64
    let text: String

    var realTimeFactor: Double? {
        guard audioSeconds > 0 else { return nil }
        return Double(inferenceMilliseconds) / 1_000 / audioSeconds
    }

    enum CodingKeys: String, CodingKey {
        case model, text
        case audioSeconds = "audio_secs"
        case loadMilliseconds = "load_ms"
        case inferenceMilliseconds = "best_ms"
    }
}

enum HistoryComparisonError: Error {
    case engineMissing
    case failed(String)
    case invalidResult
}

@MainActor
enum HistoryModelComparison {
    static func run(
        engine: URL, recording: String, model: String, language: String
    ) async throws -> HistoryModelResult {
        try Task.checkCancellation()
        let process = Process()
        let output = Pipe()
        process.executableURL = engine
        process.arguments = [
            "--transcribe-file=\(recording)", "--model=\(model)", "--json", "--local-only", "--language=\(language)",
        ]
        process.standardOutput = output
        process.standardError = output
        process.standardInput = FileHandle.nullDevice
        try process.run()
        let reader = output.fileHandleForReading
        let status = Task.detached {
            let data = reader.readDataToEndOfFile()
            process.waitUntilExit()
            return (process.terminationStatus, data)
        }
        return try await withTaskCancellationHandler {
            let (exitCode, data) = await status.value
            try Task.checkCancellation()
            let lines = String(decoding: data, as: UTF8.self).split(whereSeparator: \.isNewline)
            guard exitCode == 0 else {
                let message = lines.last(where: { $0.hasPrefix("error:") }) ?? lines.last ?? ""
                throw HistoryComparisonError.failed(String(message.prefix(700)))
            }
            guard let result = lines.reversed().lazy.compactMap({ line in
                try? JSONDecoder().decode(HistoryModelResult.self, from: Data(line.utf8))
            }).first, result.model == model, result.audioSeconds > 0 else {
                throw HistoryComparisonError.invalidResult
            }
            return result
        } onCancel: {
            if process.isRunning { process.terminate() }
        }
    }

    static func bundledEngine() throws -> URL {
        guard let url = Bundle.main.executableURL?.deletingLastPathComponent().appendingPathComponent("handy-engine"),
              FileManager.default.isExecutableFile(atPath: url.path) else {
            throw HistoryComparisonError.engineMissing
        }
        return url
    }

    nonisolated static func supports(_ model: ModelInfo, language: String) -> Bool {
        func code(_ value: String) -> String {
            let base = String(value.lowercased().prefix { $0 != "-" && $0 != "_" })
            switch base {
            case "no": return "nb"
            case "tl": return "fil"
            case "iw": return "he"
            case "jw": return "jv"
            default: return base
            }
        }
        let requested = code(language)
        return requested == "auto" || model.supportedLanguages.isEmpty ||
            model.supportedLanguages.contains { code($0) == requested }
    }

    nonisolated static func ordered(
        _ runs: [(model: ModelInfo, result: HistoryModelResult, wer: Double?)], language: String
    ) -> [ModelInfo] {
        let eligible = runs.filter {
            supports($0.model, language: language) && !$0.result.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        let hasScores = eligible.contains { $0.wer != nil }
        return eligible.sorted { first, second in
            if hasScores {
                let left = first.wer ?? .infinity
                let right = second.wer ?? .infinity
                if left != right { return left < right }
            } else if first.model.accuracyScore != second.model.accuracyScore {
                return first.model.accuracyScore > second.model.accuracyScore
            }
            if first.result.inferenceMilliseconds != second.result.inferenceMilliseconds {
                return first.result.inferenceMilliseconds < second.result.inferenceMilliseconds
            }
            return first.model.id < second.model.id
        }.map(\.model)
    }

    nonisolated static func wordErrorRate(reference: String, hypothesis: String, language: String) -> Double? {
        func words(_ text: String) -> [String] {
            let text = text.precomposedStringWithCanonicalMapping.lowercased()
            let tokenizer = NLTokenizer(unit: .word)
            tokenizer.string = text
            if language != "auto" { tokenizer.setLanguage(NLLanguage(rawValue: language)) }
            return tokenizer.tokens(for: text.startIndex..<text.endIndex).compactMap { range in
                let token = text[range]
                return token.contains(where: { $0.isLetter || $0.isNumber }) ? String(token) : nil
            }
        }
        let expected = words(reference)
        guard !expected.isEmpty else { return nil }
        let actual = words(hypothesis)
        // Bound the edit-distance work for long recordings.
        guard expected.count <= 8_000_000 / max(actual.count, 1) else { return nil }
        var previous = Array(0...actual.count)
        var current = previous
        for (index, expectedWord) in expected.enumerated() {
            current[0] = index + 1
            for (offset, actualWord) in actual.enumerated() {
                let column = offset + 1
                current[column] = min(
                    previous[column] + 1, current[column - 1] + 1,
                    previous[column - 1] + (actualWord == expectedWord ? 0 : 1)
                )
            }
            swap(&previous, &current)
        }
        return Double(previous[actual.count]) / Double(expected.count)
    }
}
