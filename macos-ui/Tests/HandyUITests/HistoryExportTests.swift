import Foundation
import Testing
@testable import HandyUI

@Suite("History transcript export")
struct HistoryExportTests {
    @Test func subtitleFormatsPreserveMillisecondsAndCueOrder() {
        let segments = [
            HistoryTimedSegment(startMs: 1_123, endMs: 2_345, text: "First cue"),
            HistoryTimedSegment(startMs: 3_602_008, endMs: 3_603_507, text: "<second> & third"),
        ]
        let srt = HistoryExportFormat.srt.render(title: "Title", text: "Different display text", segments: segments)
        #expect(srt == "1\n00:00:01,123 --> 00:00:02,345\nFirst cue\n\n2\n01:00:02,008 --> 01:00:03,507\n&lt;second&gt; &amp; third\n")
        let vtt = HistoryExportFormat.vtt.render(title: "Title", text: "", segments: segments)
        #expect(vtt == "WEBVTT\n\n00:00:01.123 --> 00:00:02.345\nFirst cue\n\n01:00:02.008 --> 01:00:03.507\n&lt;second&gt; &amp; third\n")
    }

    @Test func untimedTranscriptsExportOnlyAsText() {
        #expect(HistoryExportFormat.srt.render(title: "Title", text: "Untimed", segments: nil) == nil)
        #expect(HistoryExportFormat.vtt.render(title: "Title", text: "Untimed", segments: []) == nil)
        #expect(HistoryExportFormat.txt.render(title: "Title", text: "Untimed", segments: nil) == "Untimed\n")
        let markdown = HistoryExportFormat.md.render(title: "Two\nLines", text: "Untimed", segments: nil)
        #expect(markdown == "# Two Lines\n\nUntimed\n")
    }

    @Test func timedSegmentIPCDecodesOriginalOffsets() throws {
        let data = Data(#"[{"start_ms":30221,"end_ms":33113,"text":"Next chunk"}]"#.utf8)
        let segments = try HandyJSON.decoder.decode([HistoryTimedSegment]?.self, from: data)
        #expect(segments == [HistoryTimedSegment(startMs: 30_221, endMs: 33_113, text: "Next chunk")])
        let unavailable = try HandyJSON.decoder.decode([HistoryTimedSegment]?.self, from: Data("null".utf8))
        #expect(unavailable == nil)
    }
}
