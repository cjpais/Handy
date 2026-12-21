import AppKit
import Foundation
import Testing
@testable import HandyUI

@Suite("Notice titles, HUD sizing, overlay placement, voice silence")
@MainActor
struct HudLayoutTests {
    @Test func mapsNoticeCodesToHumanReadableTitles() {
        #expect(NoticeTitles.title(for: "PasteFailed") == "Failed to Paste Text")
        #expect(NoticeTitles.title(for: "NoMicrophone") == "No Microphone Found")
        #expect(NoticeTitles.title(for: "MicPermissionDenied") == "Microphone Access Denied")
        #expect(NoticeTitles.title(for: "PostProcessFailed") == "Pasted Without Post-Processing")
        #expect(NoticeTitles.title(for: "FilePostProcessFailed") == "Transcribed Without Post-Processing")
        #expect(NoticeTitles.title(for: "UnknownCamelCase") == "Unknown Camel Case")
        #expect(NoticeTitles.title(for: nil) == "Notice")
    }

    @Test func livePanelIsCompactForOneLineAndCapsAtMaxHeight() {
        let oneLine = NotchLayout.livePanelHeight(
            preview: "Hello there",
            translated: "",
            noticeDetail: nil,
            hasBadges: false
        )
        #expect(oneLine >= NotchLayout.liveMinHeight)
        #expect(oneLine < 118)
        #expect(!NotchLayout.livePanelOverflows(height: oneLine))

        let long = String(repeating: "word ", count: 80)
        let capped = NotchLayout.livePanelHeight(
            preview: long,
            translated: long,
            noticeDetail: "clipboard busy",
            hasBadges: true
        )
        #expect(capped == NotchLayout.liveMaxHeight)
        #expect(NotchLayout.livePanelOverflows(height: capped))

        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.phase = "recording"
        snap.partialText = "Hello there"
        state.apply(snapshot: snap)
        let size = NotchLayout.hudSize(for: state)
        #expect(size.width == NotchLayout.liveWidth)
        #expect(size.height == oneLine)
        #expect(size.height <= NotchLayout.liveMaxHeight)
    }

    @Test func overlayPositionHonorsTopAndBottomOnExternalMonitors() {
        let screen = NSRect(x: 0, y: 0, width: 1440, height: 900)
        let visible = NSRect(x: 0, y: 0, width: 1440, height: 875)
        let height: CGFloat = 40

        let topY = NotchLayout.panelOriginY(
            height: height,
            screenFrame: screen,
            visibleFrame: visible,
            hasNotch: false,
            overlayPosition: .top
        )
        #expect(topY == visible.maxY - height - NotchLayout.externalTopGap)

        let bottomY = NotchLayout.panelOriginY(
            height: height,
            screenFrame: screen,
            visibleFrame: visible,
            hasNotch: false,
            overlayPosition: .bottom
        )
        #expect(bottomY == visible.minY + NotchLayout.externalBottomGap)

        let notchY = NotchLayout.panelOriginY(
            height: height + 32,
            screenFrame: screen,
            visibleFrame: visible,
            hasNotch: true,
            overlayPosition: .bottom
        )
        #expect(notchY == screen.maxY - (height + 32))

        let state = HudState()
        #expect(state.overlayPosition == .top)
        var settings = SettingsPayload()
        settings.overlayPosition = "bottom"
        state.apply(settings: settings)
        #expect(state.overlayPosition == .bottom)
        settings.overlayPosition = nil
        state.apply(settings: settings)
        #expect(state.overlayPosition == .top)
    }

    @Test func silentVoiceModeDoesNotAnimateWaveformOrOrb() {
        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        snap.voiceActive = true
        snap.voicePaused = false
        snap.voiceSpeaking = false
        snap.ttsSpeaking = false
        snap.voiceMode = "brainstorm"
        state.apply(snapshot: snap)
        state.apply(micLevel: MicLevel(rms: 0.004, peak: 0.01, seq: 1))

        #expect(state.shouldShowHud)
        #expect(state.hudContent == .voice)
        #expect(!state.waveformAnimating)
        #expect(!state.voiceOrbAnimating)

        state.apply(micLevel: MicLevel(rms: 0.04, peak: 0.1, seq: 2))
        #expect(state.voiceOrbAnimating)
        #expect(!state.waveformAnimating)

        snap.voicePaused = true
        snap.revision = 2
        state.apply(snapshot: snap)
        #expect(!state.voiceOrbAnimating)

        snap.voicePaused = false
        snap.voiceSpeaking = true
        snap.revision = 3
        state.apply(snapshot: snap)
        state.apply(micLevel: MicLevel(rms: 0, peak: 0, seq: 3))
        #expect(state.voiceOrbAnimating)
    }

    @Test func localNoticeDismissHidesThePillUntilANewNoticeArrives() {
        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        state.apply(snapshot: snap)
        #expect(
            state.apply(
                envelope: UiEventEnvelope(
                    instanceId: "one",
                    revision: 2,
                    generation: 1,
                    event: .notice(code: "PasteFailed", level: "error", detail: "busy", cleared: false)
                )
            )
        )
        #expect(state.noticeVisible)
        #expect(state.noticeTitle == "Failed to Paste Text")
        state.dismissNoticeLocally()
        #expect(!state.noticeVisible)
        #expect(!state.shouldShowHud)

        #expect(
            state.apply(
                envelope: UiEventEnvelope(
                    instanceId: "one",
                    revision: 3,
                    generation: 1,
                    event: .notice(code: "NoMicrophone", level: "error", detail: nil, cleared: false)
                )
            )
        )
        #expect(state.noticeVisible)
        #expect(state.noticeTitle == "No Microphone Found")
    }

    @Test func overlayStyleNoneHidesDictationHudButKeepsVoiceNoticesAndSecureInput() {
        let state = HudState()
        var settings = SettingsPayload()
        settings.overlayStyle = "none"
        state.apply(settings: settings)
        #expect(state.overlayHidesDictationHud)

        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        snap.phase = "recording"
        snap.overlayState = "recording"
        state.apply(snapshot: snap)
        #expect(!state.shouldShowHud)
        #expect(state.hudContent == .hidden)

        snap.phase = "streaming"
        snap.overlayState = "streaming"
        snap.partialText = "hello"
        snap.revision = 2
        state.apply(snapshot: snap)
        #expect(!state.shouldShowHud)

        snap.phase = "transcribing"
        snap.overlayState = "transcribing"
        snap.partialText = nil
        snap.revision = 3
        state.apply(snapshot: snap)
        #expect(!state.shouldShowHud)

        snap.phase = "idle"
        snap.overlayState = "hidden"
        snap.voiceActive = true
        snap.revision = 4
        state.apply(snapshot: snap)
        #expect(state.shouldShowHud)
        #expect(state.hudContent == .voice)

        snap.voiceActive = false
        snap.secureInput = true
        snap.revision = 5
        state.apply(snapshot: snap)
        #expect(state.shouldShowHud)
        #expect(state.hudContent == .secure)

        snap.secureInput = false
        snap.noticeCode = "PasteFailed"
        snap.noticeLevel = "error"
        snap.noticeCleared = false
        snap.phase = "notice"
        snap.overlayState = "notice"
        snap.revision = 6
        state.apply(snapshot: snap)
        #expect(state.shouldShowHud)
        #expect(state.hudContent == .notice)
    }

    @Test func dismissingNoticePhaseHidesHudInsteadOfFallingThrough() {
        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        snap.phase = "notice"
        snap.overlayState = "notice"
        snap.noticeCode = "PasteFailed"
        snap.noticeLevel = "error"
        snap.noticeDetail = "busy"
        snap.noticeCleared = false
        state.apply(snapshot: snap)
        #expect(state.noticeVisible)
        #expect(state.hudContent == .notice)
        state.dismissNoticeLocally()
        #expect(!state.noticeVisible)
        #expect(!state.shouldShowHud)
        #expect(state.hudContent == .hidden)

        snap.phase = "live_notice"
        snap.overlayState = "live_notice"
        snap.partialText = "hello there"
        snap.revision = 2
        snap.noticeCode = "NoMicrophone"
        snap.noticeDetail = nil
        state.apply(snapshot: snap)
        #expect(state.noticeVisible)
        #expect(state.hudContent == .live)
        state.dismissNoticeLocally()
        #expect(!state.noticeVisible)
        #expect(!state.shouldShowHud)
        #expect(state.hudContent == .hidden)
    }

    @Test func dismissedNoticeSurvivesSameInstanceReconnectSnapshot() {
        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        snap.phase = "notice"
        snap.overlayState = "notice"
        snap.noticeCode = "PasteFailed"
        snap.noticeLevel = "error"
        snap.noticeDetail = "busy"
        snap.noticeCleared = false
        state.apply(snapshot: snap)
        state.dismissNoticeLocally()
        #expect(!state.noticeVisible)

        state.setConnected(false)
        #expect(!state.noticeVisible)

        snap.revision = 2
        state.apply(snapshot: snap)
        #expect(!state.noticeVisible)
        #expect(!state.shouldShowHud)

        snap.noticeCode = "NoMicrophone"
        snap.noticeDetail = nil
        snap.revision = 3
        state.apply(snapshot: snap)
        #expect(state.noticeVisible)
        #expect(state.shouldShowHud)
    }

    @Test func silentVoiceModeDoesNotMutateMicMetersOnceZeroed() {
        let state = HudState()
        var snap = UiSnapshot.idle(instanceId: "one")
        snap.revision = 1
        snap.voiceActive = true
        snap.voiceSpeaking = false
        snap.ttsSpeaking = false
        state.apply(snapshot: snap)
        state.apply(micLevel: MicLevel(rms: 0.004, peak: 0.01, seq: 1))
        #expect(state.micRMS == 0)
        #expect(state.micPeak == 0)
        let bars = state.waveformBars
        state.apply(micLevel: MicLevel(rms: 0.003, peak: 0.008, seq: 2))
        #expect(state.micRMS == 0)
        #expect(state.micPeak == 0)
        #expect(state.waveformBars == bars)
        #expect(!state.voiceOrbAnimating)
    }
}
