import Foundation

extension HistoryEntry {
    func canLearnCorrection(ramOnly: Bool) -> Bool {
        id > 0 && !ramOnly && !displayText.isEmpty
    }
}

enum HistoryLearningTarget: String, CaseIterable, Encodable, Decodable, Identifiable {
    case observation
    case dictionary
    case replacement

    var id: Self { self }

    var title: String {
        switch self {
        case .observation: "Remember Correction"
        case .dictionary: "Add to Dictionary"
        case .replacement: "Create Replacement"
        }
    }
}

struct HistoryLearnedCorrection: Decodable, Identifiable {
    let id: String
    let project: String?
    let mistaken: String?
    let corrected: String
    let target: HistoryLearningTarget
    let historyID: Int64?
    let historyTimestamp: Int64?

    enum CodingKeys: String, CodingKey {
        case id, project, mistaken, corrected, target
        case historyID = "history_id"
        case historyTimestamp = "history_timestamp"
    }
}

struct HistoryCorrectionSuggestion: Identifiable, Equatable {
    let mistaken: String
    let corrected: String
    let count: Int

    var id: [String] { [mistaken, corrected] }

    static func matching(
        _ records: [HistoryLearnedCorrection], entry: HistoryEntry, project: String?
    ) -> [Self] {
        struct Pair: Hashable {
            let mistaken: String
            let corrected: String
        }
        struct Source: Hashable {
            let id: Int64
            let timestamp: Int64?
        }
        var evidence: [Pair: Set<Source>] = [:]
        for record in records where record.project == project {
            guard let mistaken = record.mistaken, let id = record.historyID,
                  id != entry.id || record.historyTimestamp != entry.timestamp else { continue }
            let key = Pair(mistaken: mistaken.lowercased(), corrected: record.corrected)
            evidence[key, default: []].insert(Source(id: id, timestamp: record.historyTimestamp))
        }
        return evidence.compactMap { pair, sources in
            guard sources.count >= 2,
                  let first = pair.mistaken.first, let last = pair.mistaken.last else { return nil }
            let start = (first.isLetter || first.isNumber) ? #"\b"# : ""
            let end = (last.isLetter || last.isNumber) ? #"\b"# : ""
            let pattern = start + NSRegularExpression.escapedPattern(for: pair.mistaken) + end
            guard let range = entry.displayText.range(of: pattern, options: [.regularExpression, .caseInsensitive])
            else { return nil }
            return Self(mistaken: String(entry.displayText[range]), corrected: pair.corrected, count: sources.count)
        }.sorted {
            if $0.count != $1.count { return $0.count > $1.count }
            if $0.mistaken != $1.mistaken { return $0.mistaken < $1.mistaken }
            return $0.corrected < $1.corrected
        }
    }
}

struct HistoryRepositoryVocabulary: Decodable {
    let project: String
    let words: [String]
}

extension ControlApiClient {
    private static let historyLearningPath = "/v1/ui/history/learning"

    func historyLearnedCorrections() async throws -> [HistoryLearnedCorrection] {
        try await get(Self.historyLearningPath)
    }

    func learnHistoryCorrection(
        entryID: Int64, mistaken: String, corrected: String, target: HistoryLearningTarget, project: String?
    ) async throws -> [HistoryLearnedCorrection] {
        struct Request: Encodable {
            let action = "confirm"
            let history_id: Int64
            let mistaken: String
            let corrected: String
            let target: HistoryLearningTarget
            let project: String?
        }
        return try await post(Self.historyLearningPath, body: Request(
            history_id: entryID, mistaken: mistaken, corrected: corrected, target: target, project: project
        ))
    }

    func scanHistoryRepository(_ project: String) async throws -> HistoryRepositoryVocabulary {
        try await post(Self.historyLearningPath, body: ["action": "scan", "project": project])
    }

    func importHistoryVocabulary(project: String, words: [String]) async throws -> [HistoryLearnedCorrection] {
        struct Request: Encodable {
            let action = "import"
            let project: String
            let words: [String]
        }
        return try await post(Self.historyLearningPath, body: Request(project: project, words: words))
    }

    func undoHistoryCorrection(_ id: String) async throws -> [HistoryLearnedCorrection] {
        try await post(Self.historyLearningPath, body: ["action": "undo", "id": id])
    }
}
