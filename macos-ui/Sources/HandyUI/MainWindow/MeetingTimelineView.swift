import SwiftUI

struct MeetingTimelineView: View {
    @Environment(\.strings) private var t
    @ViewState private var segments: [HistoryTimedSegment]?
    @ViewState private var failure: String?
    let meeting: MeetingRecord
    let client: ControlApiClient
    let play: (Int64) -> Void

    nonisolated static func speakers(for segments: [HistoryTimedSegment], turns: [MeetingSpeakerTurn]) -> [[Int]] {
        var remaining = turns[...]
        return segments.map { segment in
            while let first = remaining.first, first.endMs <= segment.startMs {
                remaining.removeFirst()
            }
            var ids = Set<Int>()
            for turn in remaining {
                if turn.startMs >= segment.endMs { break }
                if turn.endMs > segment.startMs { ids.insert(turn.speakerID) }
            }
            return ids.sorted()
        }
    }

    var body: some View {
        Group {
            if let failure {
                Text(failure).foregroundStyle(.secondary)
            } else if let segments, !segments.isEmpty {
                let ids = Self.speakers(for: segments, turns: meeting.speakerTurns ?? [])
                if meeting.speakerTurns?.isEmpty == false {
                    Text(t("Speakers shown were active during the segment.")).font(.caption)
                }
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 8) {
                        ForEach(segments.indices, id: \.self) { index in
                            let segment = segments[index]
                            Button { play(segment.startMs) } label: {
                                HStack(alignment: .firstTextBaseline) {
                                    Text(historyTimestamp(segment.startMs)).monospacedDigit().foregroundStyle(RoseGlass.deepRose)
                                    VStack(alignment: .leading) {
                                        if !ids[index].isEmpty {
                                            Text(ids[index].map(speakerName).joined(separator: ", ")).font(.caption.bold())
                                        }
                                        Text(segment.text).multilineTextAlignment(.leading)
                                    }
                                }
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
                .frame(height: 210)
            } else if segments != nil {
                Text(t("Segment timing is unavailable for this transcription.")).foregroundStyle(.secondary)
            } else {
                ProgressView().controlSize(.small)
            }
        }
        .task(id: meeting.transcript) {
            failure = nil
            segments = nil
            do {
                let result = try await client.historyTimedSegments(id: meeting.historyID)
                if !Task.isCancelled { segments = result ?? [] }
            } catch {
                if !Task.isCancelled { failure = MainWindowModel.errorMessage(error) }
            }
        }
    }

    private func speakerName(_ id: Int) -> String {
        meeting.speakerNames[String(id)] ?? String(format: t("Speaker %lld"), Int64(id + 1))
    }
}
