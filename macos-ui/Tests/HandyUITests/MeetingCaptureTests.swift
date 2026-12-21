import AVFoundation
import Testing
@testable import HandyUI

@Suite("Meeting capture and analysis")
struct MeetingCaptureTests {
    @MainActor
    @Test func discardBeforeSubmissionPreventsImport() async {
        let model = readyMeeting()
        let id = await model.save(defaultTitle: "Planning", ramOnly: {
            model.discard()
            return false
        }, submit: { _ in
            Issue.record("Discarded audio reached the import request")
            return 42
        })
        #expect(id == nil)
        #expect(!model.isBusy)
    }

    @MainActor
    @Test func ramOnlyModePreventsSubmission() async {
        let model = readyMeeting()
        let id = await model.save(defaultTitle: "Planning", ramOnly: { true }, submit: { _ in
            Issue.record("RAM-only mode allowed the import request")
            return 42
        })
        #expect(id == nil)
        #expect(!model.isBusy)
    }

    @MainActor
    @Test func discardAndDismissalCannotUndoSubmittedSave() async {
        let model = readyMeeting()
        let id = await model.save(defaultTitle: "Planning", ramOnly: { false }, submit: { request in
            #expect(request.allow_http_upload)
            #expect(FileManager.default.fileExists(atPath: request.path))
            model.discard()
            model.releaseCapture()
            #expect(model.blocksDismissal)
            return 42
        })
        #expect(id == 42)
        #expect(model.selectedID == 42)
        #expect(!model.isBusy)
    }

    @MainActor
    @Test func failedSubmissionKeepsCaptureIDForRetryAndAllowsDismissal() async {
        let model = readyMeeting()
        var captureID: String?
        let id = await model.save(defaultTitle: "Planning", ramOnly: { false }, submit: { request in
            captureID = request.capture_id
            throw URLError(.networkConnectionLost)
        })
        #expect(id == nil)
        #expect(model.isBusy)
        #expect(!model.blocksDismissal)
        model.discard()
        let retried = await model.save(defaultTitle: "Planning", ramOnly: { false }, submit: { request in
            #expect(request.capture_id == captureID)
            return 42
        })
        #expect(retried == 42)
        #expect(!model.isBusy)
    }

    @MainActor
    @Test func dismissalDuringFailedSubmissionReleasesRecording() async {
        let model = readyMeeting()
        let id = await model.save(defaultTitle: "Planning", ramOnly: { false }, submit: { _ in
            model.releaseCapture()
            throw URLError(.networkConnectionLost)
        })
        #expect(id == nil)
        #expect(!model.isBusy)
    }

    @MainActor
    private func readyMeeting() -> MeetingsModel {
        let model = MeetingsModel()
        var mic = MeetingAudioTrack()
        mic.append([100, 200], at: 0)
        model.captureState = .ready(MeetingRecording(microphone: mic, systemAudio: MeetingAudioTrack()))
        return model
    }

    @Test func testTracksMixOnSharedClockAndKeepGaps() throws {
        var mic = MeetingAudioTrack()
        var system = MeetingAudioTrack()
        mic.append([100, 200], at: 1003)
        mic.append([400], at: 1007)
        system.append([20, 30], at: 1001)
        system.append([40, 50, 60], at: 1002)
        let recording = MeetingRecording(microphone: mic, systemAudio: system)

        #expect(recording.frameCount == 7)
        #expect(recording.mixedPCM(in: 0..<7) == [20, 30, 150, 260, 0, 0, 400])
    }

    @Test func testExportOpensAsSixteenKilohertzMonoPCM() throws {
        var mic = MeetingAudioTrack()
        var system = MeetingAudioTrack()
        mic.append([30_000, -30_000], at: 0)
        system.append([30_000, -30_000, 900], at: 0)
        let recording = MeetingRecording(microphone: mic, systemAudio: system)
        let file = try recording.writeWAV(id: UUID())
        defer { try? FileManager.default.removeItem(at: file.deletingLastPathComponent()) }

        let audio = try AVAudioFile(forReading: file, commonFormat: .pcmFormatInt16, interleaved: true)
        let buffer = try #require(AVAudioPCMBuffer(pcmFormat: audio.processingFormat, frameCapacity: 3))
        try audio.read(into: buffer)
        #expect(audio.fileFormat.sampleRate == 16_000)
        #expect(audio.fileFormat.channelCount == 1)
        #expect(audio.length == 3)
        let samples = try #require(buffer.int16ChannelData?[0])
        #expect(Array(UnsafeBufferPointer(start: samples, count: 3)) == [Int16.max, Int16.min, 900])
    }

    @Test func timelineIncludesOverlappingSpeakersWithoutGuessingAcrossGaps() {
        let segments = [0, 1000, 2000, 3000].map { start in
            HistoryTimedSegment(startMs: Int64(start), endMs: Int64(start + 1000), text: "Speech")
        }
        let turns = [
            MeetingSpeakerTurn(speakerID: 1, startMs: 500, endMs: 1300),
            MeetingSpeakerTurn(speakerID: 0, startMs: 1000, endMs: 1500),
            MeetingSpeakerTurn(speakerID: 1, startMs: 1400, endMs: 2000),
            MeetingSpeakerTurn(speakerID: 2, startMs: 3000, endMs: 4000),
        ]
        #expect(MeetingTimelineView.speakers(for: segments, turns: turns) == [[1], [0, 1], [], [2]])
    }

    @Test func testDecodedSpeakerOffsetsAndConfirmedNamesStaySeparate() throws {
        let data = Data("""
        {"history_id":8,"title":"Sprint planning","source_name":"Meeting-1.wav","transcript":"Hello",
         "speaker_turns":[{"speaker_id":1,"start_ms":635,"end_ms":1210}],
         "speaker_names":{"1":"Alex"},
         "notes":null,"speaker_error":false,"notes_error":false,"speaker_running":false,"notes_running":false}
        """.utf8)
        let meeting = try HandyJSON.decoder.decode(MeetingRecord.self, from: data)
        #expect(meeting.speakerTurns?.first?.startMs == 635)
        #expect(meeting.speakerTurns?.first?.speakerID == 1)
        #expect(meeting.speakerNames["1"] == "Alex")
        #expect(meeting.speakerNames["0"] == nil)
    }
}
