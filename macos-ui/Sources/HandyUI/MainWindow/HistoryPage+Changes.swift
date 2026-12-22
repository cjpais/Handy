import Foundation

enum HistoryChange {
    case upsert(HistoryEntry)
    case saved(Int64, Bool)
    case deleted([Int64])
}

extension HistoryEntry {
    var historySearchByteCount: Int {
        title.utf8.count + fileName.utf8.count + transcriptionText.utf8.count
            + (postProcessedText?.utf8.count ?? 0) + (sourceName?.utf8.count ?? 0)
            + (language?.utf8.count ?? 0)
    }

    func matchesHistoryQuery(_ query: String) -> Bool {
        query.isEmpty || title.localizedCaseInsensitiveContains(query)
            || fileName.localizedCaseInsensitiveContains(query)
            || transcriptionText.localizedCaseInsensitiveContains(query)
            || postProcessedText?.localizedCaseInsensitiveContains(query) == true
            || sourceName?.localizedCaseInsensitiveContains(query) == true
            || language?.localizedCaseInsensitiveContains(query) == true
    }
}

extension HistoryPage {
    // RAM ids descend from -1; disk ids increase. Both sections are newest first.
    private static func precedes(_ lhs: Int64, _ rhs: Int64) -> Bool {
        lhs < 0 ? lhs < rhs : rhs > 0 && lhs > rhs
    }

    private func position(of id: Int64) -> Int {
        var low = 0
        var high = entries.count
        while low < high {
            let mid = low + (high - low) / 2
            if Self.precedes(entries[mid].id, id) { low = mid + 1 } else { high = mid }
        }
        return low
    }

    mutating func append(_ page: HistoryPage) {
        for entry in page.entries where entries.last.map({ Self.precedes($0.id, entry.id) }) ?? true {
            entries.append(entry)
        }
        hasMore = page.hasMore
        nextCursor = page.nextCursor
    }

    mutating func apply(_ change: HistoryChange, query: String) {
        switch change {
        case .upsert(let entry):
            // The cursor remains valid even if its row is removed or stops matching.
            if hasMore, let nextCursor, Self.precedes(nextCursor, entry.id) { return }
            let index = position(of: entry.id)
            let exists = index < entries.count && entries[index].id == entry.id
            if !entry.matchesHistoryQuery(query) {
                if exists { entries.remove(at: index) }
            } else if exists {
                if entries[index] != entry { entries[index] = entry }
            } else {
                entries.insert(entry, at: index)
            }
        case .saved(let id, let saved):
            let index = position(of: id)
            if index < entries.count, entries[index].id == id { entries[index].saved = saved }
        case .deleted(let ids):
            if ids.count == 1, let id = ids.first {
                let index = position(of: id)
                if index < entries.count, entries[index].id == id { entries.remove(at: index) }
            } else {
                let deleted = Set(ids)
                entries.removeAll { deleted.contains($0.id) }
            }
        }
    }
}
