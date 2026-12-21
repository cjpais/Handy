import Foundation
import Testing
@testable import HandyUI

@Suite("UiEvent JSON decoding")
struct EventDecodingTests {
    private let decoder = HandyJSON.decoder

    @Test func decodesSnapshotEventAndEnvelope() throws {
        let json = """
        {
          "instance_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
          "revision": 4,
          "generation": 1,
          "event": {
            "type": "snapshot",
            "instance_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "revision": 4,
            "generation": 1,
            "phase": "recording",
            "profile": "dev-ide",
            "lang": "en",
            "overlay_state": "recording",
            "partial_text": "hello",
            "translated": null,
            "final_text": null,
            "original": null,
            "notice_code": null,
            "notice_level": null,
            "notice_detail": null,
            "notice_cleared": true,
            "secure_input": false,
            "tts_speaking": false,
            "voice_active": false,
            "voice_mode": "off",
            "voice_paused": false,
            "voice_speaking": false,
            "voice_status": null,
            "hermes_pending_count": 0,
            "hermes_approval_id": null,
            "hermes_summary": null
          }
        }
        """
        let envelope = try decoder.decode(UiEventEnvelope.self, from: Data(json.utf8))
        #expect(envelope.instanceId == "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        #expect(envelope.revision == 4)
        #expect(envelope.generation == 1)
        guard case .snapshot(let snapshot) = envelope.event else {
            Issue.record("expected snapshot event")
            return
        }
        #expect(snapshot.phase == "recording")
        #expect(snapshot.profile == "dev-ide")
        #expect(snapshot.partialText == "hello")
        #expect(snapshot.noticeCleared)
        #expect(snapshot.voiceMode == "off")
    }

    @Test func decodesPhase() throws {
        let event = try decodeEvent("""
        {"type":"phase","phase":"transcribing","profile":null,"lang":"ru","overlay_state":"transcribing"}
        """)
        guard case .phase(let phase, let profile, let lang, let overlay) = event else {
            Issue.record("expected phase")
            return
        }
        #expect(phase == "transcribing")
        #expect(profile == nil)
        #expect(lang == "ru")
        #expect(overlay == "transcribing")
    }

    @Test func decodesMicLevelEventAndSseSample() throws {
        let event = try decodeEvent(#"{"type":"mic_level","rms":0.25,"peak":0.8}"#)
        guard case .micLevel(let rms, let peak) = event else {
            Issue.record("expected mic_level")
            return
        }
        #expect(rms == 0.25)
        #expect(peak == 0.8)

        let sample = try decoder.decode(
            MicLevel.self,
            from: Data(#"{"rms":0.25,"peak":0.8,"seq":12}"#.utf8)
        )
        #expect(sample.rms == 0.25)
        #expect(sample.peak == 0.8)
        #expect(sample.seq == 12)
    }

    @Test func decodesPartialText() throws {
        let event = try decodeEvent(#"{"type":"partial_text","text":"привет","translated":"hello"}"#)
        guard case .partialText(let text, let translated) = event else {
            Issue.record("expected partial_text")
            return
        }
        #expect(text == "привет")
        #expect(translated == "hello")
    }

    @Test func decodesFinalText() throws {
        let event = try decodeEvent(#"{"type":"final_text","text":"Hello world","original":"Привет мир"}"#)
        guard case .finalText(let text, let original) = event else {
            Issue.record("expected final_text")
            return
        }
        #expect(text == "Hello world")
        #expect(original == "Привет мир")
    }

    @Test func decodesNotice() throws {
        let event = try decodeEvent(
            #"{"type":"notice","code":"PasteFailed","level":"error","detail":"clipboard busy","cleared":false}"#
        )
        guard case .notice(let code, let level, let detail, let cleared) = event else {
            Issue.record("expected notice")
            return
        }
        #expect(code == "PasteFailed")
        #expect(level == "error")
        #expect(detail == "clipboard busy")
        #expect(!cleared)
    }

    @Test func decodesSecureInput() throws {
        let event = try decodeEvent(#"{"type":"secure_input","active":true}"#)
        guard case .secureInput(let active) = event else {
            Issue.record("expected secure_input")
            return
        }
        #expect(active)
    }

    @Test func decodesTtsState() throws {
        let event = try decodeEvent(#"{"type":"tts_state","speaking":true}"#)
        guard case .ttsState(let speaking) = event else {
            Issue.record("expected tts_state")
            return
        }
        #expect(speaking)
    }

    @Test func decodesVoiceState() throws {
        let event = try decodeEvent(
            #"{"type":"voice_state","active":true,"mode":"pair_programming","paused":false,"speaking":true,"status":"speaking"}"#
        )
        guard case .voiceState(let active, let mode, let paused, let speaking, let status) = event else {
            Issue.record("expected voice_state")
            return
        }
        #expect(active)
        #expect(mode == "pair_programming")
        #expect(!paused)
        #expect(speaking)
        #expect(status == "speaking")
    }

    @Test func decodesHermesApproval() throws {
        let event = try decodeEvent(
            #"{"type":"hermes_approval","pending_count":2,"approval_id":"appr-1","summary":"Run tests"}"#
        )
        guard case .hermesApproval(let count, let id, let summary) = event else {
            Issue.record("expected hermes_approval")
            return
        }
        #expect(count == 2)
        #expect(id == "appr-1")
        #expect(summary == "Run tests")
    }

    @Test func decodesSettingsChanged() throws {
        let event = try decodeEvent(#"{"type":"settings_changed"}"#)
        guard case .settingsChanged = event else {
            Issue.record("expected settings_changed")
            return
        }
    }

    @Test func decodesControlDiscoveryAndRestPayloads() throws {
        let discovery = try decoder.decode(
            ControlDiscovery.self,
            from: Data(
                """
                {"url":"http://127.0.0.1:18423","mcp_url":"http://127.0.0.1:18423/mcp","token":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","pid":42,"version":"0.7.0"}
                """.utf8
            )
        )
        #expect(discovery.mcpUrl.hasSuffix("/mcp"))
        #expect(discovery.token.count == 64)

        let status = try decoder.decode(
            StatusResponse.self,
            from: Data(
                """
                {"version":"0.7.0","is_recording":false,"model_load_status":{"is_loaded":true,"current_model":"small"},"selected_model":"small","selected_language":"en","selected_microphone":null,"post_process_enabled":true,"post_process_provider_id":"local-ru-editor"}
                """.utf8
            )
        )
        #expect(status.selectedModel == "small")
        #expect(status.postProcessEnabled)

        let history = try decoder.decode(
            HistoryPage.self,
            from: Data(
                """
                {"entries":[{"id":9,"file_name":"a.wav","timestamp":1,"saved":false,"title":"Hi","transcription_text":"Hi","post_processed_text":null,"post_process_prompt":null,"post_process_requested":false,"source_name":null,"language":"en","language_source":"selected"}],"has_more":false,"next_cursor":null}
                """.utf8
            )
        )
        #expect(history.entries.count == 1)
        #expect(history.entries[0].displayText == "Hi")

        let open = try decoder.decode(
            OpenWindowResponse.self,
            from: Data(#"{"ok":true,"target":"voice-canvas"}"#.utf8)
        )
        #expect(open.target == "voice-canvas")

        let toggle = try decoder.decode(ToggleResponse.self, from: Data(#"{"queued":true}"#.utf8))
        #expect(toggle.queued)

        let cancel = try decoder.decode(OkResponse.self, from: Data(#"{"ok":true}"#.utf8))
        #expect(cancel.ok)

        let active = try decoder.decode(
            ActiveAppResponse.self,
            from: Data(#"{"bundle_id":"com.apple.dt.Xcode","app_name":"Xcode","matched_profile_id":"dev-ide"}"#.utf8)
        )
        #expect(active.matchedProfileId == "dev-ide")
        #expect(active.appName == "Xcode")

        let settings = try decoder.decode(
            SettingsPayload.self,
            from: Data(#"{"selected_model":"small","overlay_position":"bottom","overlay_style":"none"}"#.utf8)
        )
        #expect(settings.overlayPosition == "bottom")
        #expect(settings.overlayStyle == "none")
        #expect(OverlayPlacement.parse(settings.overlayPosition) == .bottom)
        #expect(OverlayPlacement.parse(nil) == .top)
        #expect(OverlayPlacement.parse("top") == .top)
        #expect(OverlayStyleSetting.parse(settings.overlayStyle) == "none")
        #expect(OverlayStyleSetting.parse(nil) == OverlayStyleSetting.default)
        #expect(OverlayStyleSetting.hidesDictationHud("none"))
        #expect(!OverlayStyleSetting.hidesDictationHud("live"))
    }

    @Test func sseParserReadsNamedSnapshotAndMicLevel() {
        var parser = SseParser()
        #expect(parser.push(line: "event: snapshot") == nil)
        #expect(
            parser.push(
                line:
                    #"data: {"instance_id":"abc","revision":1,"generation":0,"event":{"type":"snapshot","instance_id":"abc","revision":1,"generation":0,"phase":"idle","profile":null,"lang":null,"overlay_state":null,"partial_text":null,"translated":null,"final_text":null,"original":null,"notice_code":null,"notice_level":null,"notice_detail":null,"notice_cleared":true,"secure_input":false,"tts_speaking":false,"voice_active":false,"voice_mode":"off","voice_paused":false,"voice_speaking":false,"voice_status":null,"hermes_pending_count":0,"hermes_approval_id":null,"hermes_summary":null}}"#
            ) == nil
        )
        let snapshotFrame = parser.push(line: "")
        guard case .envelope(let envelope) = snapshotFrame else {
            Issue.record("expected snapshot envelope")
            return
        }
        #expect(envelope.revision == 1)

        #expect(parser.push(line: ": keepalive") == nil)
        #expect(parser.push(line: "event: mic_level") == nil)
        #expect(parser.push(line: #"data: {"rms":0.1,"peak":0.4,"seq":3}"#) == nil)
        let micFrame = parser.push(line: "")
        guard case .micLevel(let level) = micFrame else {
            Issue.record("expected mic_level frame")
            return
        }
        #expect(level.seq == 3)
    }

    @Test func byteLevelSseReaderDispatchesKeepaliveSnapshotPhaseAndMicLevel() {
        let snapshotJSON =
            #"{"instance_id":"abc","revision":1,"generation":0,"event":{"type":"snapshot","instance_id":"abc","revision":1,"generation":0,"phase":"idle","profile":null,"lang":null,"overlay_state":null,"partial_text":"привет","translated":null,"final_text":null,"original":null,"notice_code":null,"notice_level":null,"notice_detail":null,"notice_cleared":true,"secure_input":false,"tts_speaking":false,"voice_active":false,"voice_mode":"off","voice_paused":false,"voice_speaking":false,"voice_status":null,"hermes_pending_count":0,"hermes_approval_id":null,"hermes_summary":null}}"#
        let phaseJSON =
            #"{"instance_id":"abc","revision":2,"generation":0,"event":{"type":"phase","phase":"recording","profile":"dev-ide","lang":"ru","overlay_state":"recording"}}"#
        let payload =
            ": keepalive\n\n"
            + "event: snapshot\n"
            + "data: \(snapshotJSON)\n\n"
            + "event: phase\n"
            + "data: \(phaseJSON)\n\n"
            + "event: mic_level\n"
            + "data: {\"rms\":0.1,\"peak\":0.4,\"seq\":3}\n\n"
        let frames = SseFraming.payloads(from: payload)
        #expect(frames.count == 3)

        guard case .envelope(let snapshotEnvelope) = frames[0] else {
            Issue.record("expected snapshot envelope")
            return
        }
        #expect(snapshotEnvelope.revision == 1)
        guard case .snapshot(let snapshot) = snapshotEnvelope.event else {
            Issue.record("expected snapshot event")
            return
        }
        #expect(snapshot.partialText == "привет")

        guard case .envelope(let phaseEnvelope) = frames[1] else {
            Issue.record("expected phase envelope")
            return
        }
        guard case .phase(let phase, let profile, let lang, let overlay) = phaseEnvelope.event else {
            Issue.record("expected phase event")
            return
        }
        #expect(phase == "recording")
        #expect(profile == "dev-ide")
        #expect(lang == "ru")
        #expect(overlay == "recording")

        guard case .micLevel(let level) = frames[2] else {
            Issue.record("expected mic_level frame")
            return
        }
        #expect(level.rms == 0.1)
        #expect(level.peak == 0.4)
        #expect(level.seq == 3)
    }

    @Test func sseLineReaderPreservesEmptyLinesAndStripsCarriageReturn() {
        var reader = SseLineReader()
        var lines: [String] = []
        for byte in Data(": keepalive\r\n\r\n".utf8) {
            if let line = reader.push(byte) {
                lines.append(line)
            }
        }
        #expect(lines == [": keepalive", ""])
    }

    private func decodeEvent(_ json: String) throws -> UiEvent {
        try decoder.decode(UiEvent.self, from: Data(json.utf8))
    }
}

@Suite("HudState revision monotonicity")
@MainActor
struct HudStateRevisionTests {
    @Test func ignoresStaleRevisionsForTheSameInstance() {
        let state = HudState()
        let first = envelope(instance: "one", revision: 1, event: .phase(phase: "recording", profile: nil, lang: nil, overlayState: "recording"))
        #expect(state.apply(envelope: first))
        #expect(state.snapshot.phase == "recording")
        #expect(state.lastRevision == 1)

        let stale = envelope(instance: "one", revision: 1, event: .phase(phase: "idle", profile: nil, lang: nil, overlayState: "hidden"))
        #expect(!state.apply(envelope: stale))
        #expect(state.snapshot.phase == "recording")

        let older = envelope(instance: "one", revision: 0, event: .partialText(text: "nope", translated: nil))
        #expect(!state.apply(envelope: older))
        #expect(state.snapshot.partialText == nil)

        let next = envelope(instance: "one", revision: 2, event: .partialText(text: "hello", translated: "hi"))
        #expect(state.apply(envelope: next))
        #expect(state.snapshot.partialText == "hello")
        #expect(state.snapshot.translated == "hi")
        #expect(state.lastRevision == 2)
    }

    @Test func snapshotEventResetsRevisionCursor() {
        let state = HudState()
        #expect(state.apply(envelope: envelope(instance: "one", revision: 5, event: .secureInput(active: true))))
        #expect(state.lastRevision == 5)

        var stale = UiSnapshot.idle(instanceId: "one")
        stale.revision = 3
        stale.phase = "idle"
        stale.secureInput = false
        let staleEnvelope = UiEventEnvelope(
            instanceId: "one",
            revision: 3,
            generation: 0,
            event: .snapshot(stale)
        )
        #expect(!state.apply(envelope: staleEnvelope))
        #expect(state.lastRevision == 5)
        #expect(state.snapshot.secureInput)

        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 5
        snap.phase = "idle"
        snap.secureInput = false
        let snapshotEnvelope = UiEventEnvelope(
            instanceId: "one",
            revision: 5,
            generation: 0,
            event: .snapshot(snap)
        )
        #expect(state.apply(envelope: snapshotEnvelope))
        #expect(state.lastRevision == 5)
        #expect(!state.snapshot.secureInput)

        #expect(state.apply(envelope: envelope(instance: "one", revision: 6, event: .ttsState(speaking: true))))
        #expect(state.snapshot.ttsSpeaking)
    }

    @Test func sameInstanceSnapshotRejectsOlderRevisionAndAcceptsNewInstance() {
        let state = HudState()
        var first = UiSnapshot.idle(instanceId: "one")
        first.revision = 8
        first.phase = "recording"
        #expect(
            state.apply(
                envelope: UiEventEnvelope(
                    instanceId: "one",
                    revision: 8,
                    generation: 0,
                    event: .snapshot(first)
                )
            )
        )
        #expect(state.lastRevision == 8)

        var older = UiSnapshot.idle(instanceId: "one")
        older.revision = 7
        older.phase = "idle"
        #expect(
            !state.apply(
                envelope: UiEventEnvelope(
                    instanceId: "one",
                    revision: 7,
                    generation: 0,
                    event: .snapshot(older)
                )
            )
        )
        #expect(state.snapshot.phase == "recording")
        #expect(state.lastRevision == 8)

        var nextInstance = UiSnapshot.idle(instanceId: "two")
        nextInstance.revision = 1
        nextInstance.phase = "streaming"
        #expect(
            state.apply(
                envelope: UiEventEnvelope(
                    instanceId: "two",
                    revision: 1,
                    generation: 0,
                    event: .snapshot(nextInstance)
                )
            )
        )
        #expect(state.instanceId == "two")
        #expect(state.lastRevision == 1)
        #expect(state.snapshot.phase == "streaming")
    }

    @Test func lockedIsRecordingAndCancelledHidesHud() {
        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        state.apply(snapshot: snap)

        #expect(
            state.apply(
                envelope: envelope(
                    instance: "one",
                    revision: 2,
                    event: .phase(phase: "locked", profile: nil, lang: nil, overlayState: "locked")
                )
            )
        )
        #expect(state.isRecordingLike)
        #expect(state.shouldShowHud)
        #expect(state.menuPhaseLabel == "Recording (Locked)")
        #expect(state.waveformAnimating)

        #expect(
            state.apply(
                envelope: envelope(
                    instance: "one",
                    revision: 3,
                    event: .phase(phase: "cancelled", profile: nil, lang: nil, overlayState: "cancelled")
                )
            )
        )
        #expect(!state.shouldShowHud)
        #expect(state.hudContent == .hidden)
        #expect(state.snapshot.partialText == nil)
        #expect(state.snapshot.finalText == nil)
    }

    @Test func finalTextThenIdleThenSecureInputShowsSecurePill() {
        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        snap.phase = "recording"
        state.apply(snapshot: snap)

        #expect(state.apply(envelope: envelope(instance: "one", revision: 2, event: .finalText(text: "Hello world", original: "src"))))
        #expect(state.previewText == "Hello world")
        #expect(state.hudContent == .live)

        #expect(
            state.apply(
                envelope: envelope(
                    instance: "one",
                    revision: 3,
                    event: .phase(phase: "idle", profile: nil, lang: nil, overlayState: "hidden")
                )
            )
        )
        #expect(state.previewText.isEmpty)
        #expect(state.snapshot.finalText == nil)
        #expect(state.snapshot.original == nil)
        #expect(state.snapshot.partialText == nil)
        #expect(state.snapshot.translated == nil)
        #expect(!state.shouldShowHud)

        #expect(state.apply(envelope: envelope(instance: "one", revision: 4, event: .secureInput(active: true))))
        #expect(state.shouldShowHud)
        #expect(state.hudContent == .secure)
        #expect(state.previewText.isEmpty)
    }

    @Test func disconnectResetsHudProjection() {
        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        snap.phase = "recording"
        snap.partialText = "hello"
        snap.translated = "hi"
        snap.finalText = "Hello"
        snap.original = "src"
        snap.voiceActive = true
        snap.secureInput = true
        state.apply(snapshot: snap)
        state.apply(micLevel: MicLevel(rms: 0.4, peak: 0.8, seq: 1))
        state.setConnected(true)

        state.setConnected(false)
        #expect(!state.connected)
        #expect(state.snapshot.phase == "idle")
        #expect(state.snapshot.partialText == nil)
        #expect(state.snapshot.translated == nil)
        #expect(state.snapshot.finalText == nil)
        #expect(state.snapshot.original == nil)
        #expect(!state.snapshot.voiceActive)
        #expect(!state.snapshot.secureInput)
        #expect(state.micRMS == 0)
        #expect(state.micPeak == 0)
        #expect(!state.shouldShowHud)
    }

    @Test func newInstanceIdResetsRevisionCursor() {
        let state = HudState()
        #expect(state.apply(envelope: envelope(instance: "one", revision: 9, event: .phase(phase: "recording", profile: nil, lang: nil, overlayState: "recording"))))
        #expect(state.lastRevision == 9)

        #expect(state.apply(envelope: envelope(instance: "two", revision: 1, event: .phase(phase: "streaming", profile: "dev-ide", lang: "en", overlayState: "streaming"))))
        #expect(state.instanceId == "two")
        #expect(state.lastRevision == 1)
        #expect(state.snapshot.phase == "streaming")
        #expect(state.snapshot.profile == "dev-ide")
    }

    @Test func appliesEveryEventVariantOntoTheSnapshot() {
        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        state.apply(snapshot: snap)

        #expect(state.apply(envelope: envelope(instance: "one", revision: 2, event: .phase(phase: "recording", profile: "p", lang: "en", overlayState: "recording"))))
        #expect(state.apply(envelope: envelope(instance: "one", revision: 3, event: .micLevel(rms: 0.2, peak: 0.5))))
        #expect(state.micRMS == 0.2)
        #expect(state.apply(envelope: envelope(instance: "one", revision: 4, event: .partialText(text: "a", translated: "b"))))
        #expect(state.apply(envelope: envelope(instance: "one", revision: 5, event: .finalText(text: "done", original: "src"))))
        #expect(state.snapshot.finalText == "done")
        #expect(state.snapshot.partialText == nil)
        #expect(state.apply(envelope: envelope(instance: "one", revision: 6, event: .notice(code: "PasteFailed", level: "error", detail: "x", cleared: false))))
        #expect(state.noticeVisible)
        #expect(state.apply(envelope: envelope(instance: "one", revision: 7, event: .notice(code: "PasteFailed", level: "error", detail: nil, cleared: true))))
        #expect(!state.noticeVisible)
        #expect(state.apply(envelope: envelope(instance: "one", revision: 8, event: .secureInput(active: true))))
        #expect(state.apply(envelope: envelope(instance: "one", revision: 9, event: .ttsState(speaking: true))))
        #expect(state.apply(envelope: envelope(instance: "one", revision: 10, event: .voiceState(active: true, mode: "brainstorm", paused: true, speaking: false, status: "paused"))))
        #expect(state.snapshot.voicePaused)
        #expect(state.apply(envelope: envelope(instance: "one", revision: 11, event: .hermesApproval(pendingCount: 1, approvalId: "z", summary: "ok"))))
        #expect(state.snapshot.hermesPendingCount == 1)
        #expect(state.apply(envelope: envelope(instance: "one", revision: 12, event: .settingsChanged)))
        #expect(state.lastRevision == 12)
        #expect(state.shouldShowHud)
    }

    private func envelope(instance: String, revision: UInt64, event: UiEvent) -> UiEventEnvelope {
        UiEventEnvelope(instanceId: instance, revision: revision, generation: 1, event: event)
    }
}
