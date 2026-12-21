import AppKit
import SwiftUI

enum HistoryExportFormat: String, CaseIterable, Identifiable {
    case txt, md, srt, vtt

    var id: Self { self }
    var title: String { self == .md ? "Markdown" : rawValue.uppercased() }
    var requiresTiming: Bool { self == .srt || self == .vtt }

    func render(title: String, text: String, segments: [HistoryTimedSegment]?) -> String? {
        switch self {
        case .txt:
            return text.isEmpty ? nil : text + "\n"
        case .md:
            let heading = title.split(whereSeparator: \.isNewline).joined(separator: " ")
            return text.isEmpty ? nil : "# \(heading)\n\n\(text)\n"
        case .srt, .vtt:
            guard let segments, !segments.isEmpty else { return nil }
            let cues = segments.enumerated().map { index, segment in
                let timing = "\(timestamp(segment.startMs)) --> \(timestamp(segment.endMs))"
                let text = segment.text.split(whereSeparator: \.isNewline).joined(separator: "\n")
                    .replacingOccurrences(of: "&", with: "&amp;")
                    .replacingOccurrences(of: "<", with: "&lt;")
                    .replacingOccurrences(of: ">", with: "&gt;")
                return self == .srt ? "\(index + 1)\n\(timing)\n\(text)" : "\(timing)\n\(text)"
            }
            return (self == .vtt ? "WEBVTT\n\n" : "") + cues.joined(separator: "\n\n") + "\n"
        }
    }

    private func timestamp(_ milliseconds: Int64) -> String {
        historyTimestamp(milliseconds) + String(format: self == .srt ? ",%03lld" : ".%03lld", milliseconds % 1000)
    }
}

func historyTimestamp(_ milliseconds: Int64) -> String {
    let seconds = milliseconds / 1000
    return String(format: "%02lld:%02lld:%02lld", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

@MainActor
func selectHistoryExportDestination(entry: HistoryEntry?, format: HistoryExportFormat,
                                    prompt: String) async -> URL? {
    let panel: NSSavePanel
    if let entry {
        let save = NSSavePanel()
        save.nameFieldStringValue = "transcription-\(entry.id).\(format.rawValue)"
        panel = save
    } else {
        let open = NSOpenPanel()
        open.canChooseFiles = false
        open.canChooseDirectories = true
        open.canCreateDirectories = true
        panel = open
    }
    panel.prompt = prompt
    return await panel.begin() == .OK ? panel.url : nil
}

func historyExportText(_ entry: HistoryEntry, format: HistoryExportFormat,
                       client: ControlApiClient) async throws -> String? {
    let segments: [HistoryTimedSegment]?
    if format.requiresTiming {
        guard entry.hasTimedSegments == true else { return nil }
        segments = try await client.historyTimedSegments(id: entry.id)
    } else {
        segments = nil
    }
    return format.render(title: entry.title, text: entry.displayText, segments: segments)
}
