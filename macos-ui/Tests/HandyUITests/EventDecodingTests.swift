import Foundation
import Testing
@testable import HandyUI

@Suite("SSE framing and event decoding")
struct EventDecodingTests {
    @Test func byteLevelSseReaderHandlesKeepaliveCRLFAndTypedFrames() {
        let snapshotJSON =
            #"{"instance_id":"abc","revision":1,"generation":0,"event":{"type":"snapshot","instance_id":"abc","revision":1,"generation":0,"phase":"idle","profile":null,"lang":null,"overlay_state":null,"partial_text":"привет","translated":null,"final_text":null,"original":null,"notice_code":null,"notice_level":null,"notice_detail":null,"notice_cleared":true,"secure_input":false,"tts_speaking":false,"voice_active":false,"voice_mode":"off","voice_paused":false,"voice_speaking":false,"voice_status":null,"hermes_pending_count":0,"hermes_approval_id":null,"hermes_summary":null}}"#
        let phaseJSON =
            #"{"instance_id":"abc","revision":2,"generation":0,"event":{"type":"phase","phase":"recording","profile":"dev-ide","lang":"ru","overlay_state":"recording"}}"#
        let payload =
            ": keepalive\r\n\r\n"
            + "event: snapshot\r\n"
            + "data: \(snapshotJSON)\r\n\r\n"
            + "event: phase\n"
            + "data: \(phaseJSON)\n\n"
            + "event: mic_level\n"
            + "data: {\"rms\":0.1,\"peak\":0.4,\"seq\":3}\n\n"
        let frames = SseFraming.payloads(from: payload)
        #expect(frames.count == 3)

        guard case .envelope(let snapshotEnvelope) = frames[0],
              case .snapshot(let snapshot) = snapshotEnvelope.event
        else {
            Issue.record("expected snapshot envelope")
            return
        }
        #expect(snapshotEnvelope.revision == 1)
        #expect(snapshot.partialText == "привет")

        guard case .envelope(let phaseEnvelope) = frames[1],
              case .phase(let phase, let profile, let lang, let overlay) = phaseEnvelope.event
        else {
            Issue.record("expected phase envelope")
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

    @Test func overlayPlacementAndStyleParsing() {
        #expect(OverlayPlacement.parse("bottom") == .bottom)
        #expect(OverlayPlacement.parse("top") == .top)
        #expect(OverlayPlacement.parse(nil) == .top)
        #expect(OverlayStyleSetting.parse("none") == "none")
        #expect(OverlayStyleSetting.parse(nil) == OverlayStyleSetting.default)
        #expect(OverlayStyleSetting.hidesDictationHud("none"))
        #expect(!OverlayStyleSetting.hidesDictationHud("live"))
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

    @Test func sameInstanceSnapshotRejectsOlderRevisionAndAcceptsNewInstance() {
        let state = HudState()
        var first = UiSnapshot.idle(instanceId: "one")
        first.revision = 8
        first.phase = "recording"
        #expect(state.apply(envelope: UiEventEnvelope(instanceId: "one", revision: 8, generation: 0, event: .snapshot(first))))

        var older = UiSnapshot.idle(instanceId: "one")
        older.revision = 7
        older.phase = "idle"
        #expect(!state.apply(envelope: UiEventEnvelope(instanceId: "one", revision: 7, generation: 0, event: .snapshot(older))))
        #expect(state.snapshot.phase == "recording")

        var same = UiSnapshot.idle(instanceId: "one")
        same.revision = 8
        same.phase = "idle"
        #expect(state.apply(envelope: UiEventEnvelope(instanceId: "one", revision: 8, generation: 0, event: .snapshot(same))))
        #expect(state.snapshot.phase == "idle")

        var nextInstance = UiSnapshot.idle(instanceId: "two")
        nextInstance.revision = 1
        nextInstance.phase = "streaming"
        #expect(state.apply(envelope: UiEventEnvelope(instanceId: "two", revision: 1, generation: 0, event: .snapshot(nextInstance))))
        #expect(state.instanceId == "two")
        #expect(state.lastRevision == 1)
        #expect(state.snapshot.phase == "streaming")
    }

    @Test func lockedIsRecordingAndCancelledHidesHud() {
        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        state.apply(snapshot: snap)

        #expect(state.apply(envelope: envelope(instance: "one", revision: 2, event: .phase(phase: "locked", profile: nil, lang: nil, overlayState: "locked"))))
        #expect(state.isRecordingLike)
        #expect(state.shouldShowHud)
        #expect(state.menuPhaseLabel == "Recording (Locked)")
        #expect(state.waveformAnimating)

        #expect(state.apply(envelope: envelope(instance: "one", revision: 3, event: .phase(phase: "cancelled", profile: nil, lang: nil, overlayState: "cancelled"))))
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

        #expect(state.apply(envelope: envelope(instance: "one", revision: 3, event: .phase(phase: "idle", profile: nil, lang: nil, overlayState: "hidden"))))
        #expect(state.previewText.isEmpty)
        #expect(!state.shouldShowHud)

        #expect(state.apply(envelope: envelope(instance: "one", revision: 4, event: .secureInput(active: true))))
        #expect(state.shouldShowHud)
        #expect(state.hudContent == .secure)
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
        #expect(state.snapshot.finalText == nil)
        #expect(!state.snapshot.voiceActive)
        #expect(!state.snapshot.secureInput)
        #expect(state.micRMS == 0)
        #expect(!state.shouldShowHud)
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
