import Foundation
import Observation

/// Which HUD chrome the overlay should draw for the current snapshot.
enum HudContent: Equatable, Sendable {
    case hidden
    case voice
    case secure
    case notice
    case working
    case live
    case recording
}

/// Projects `UiSnapshot` + SSE envelopes into HUD-facing state, including a
/// smoothed 9-bar waveform driven by `mic_level`.
@MainActor
@Observable
final class HudState {
    let appearance = AppAppearance()
    private var t: L10n { appearance.strings }

    static let barCount = 9

    var snapshot: UiSnapshot = .idle()
    var connected = false
    var lastRevision: UInt64 = 0
    var instanceId: String = ""
    var micRMS: Float = 0
    var micPeak: Float = 0
    var waveformBars: [Float] = Array(repeating: 0, count: barCount)
    var overlayPosition: OverlayPlacement = .top
    var overlayStyle: String = OverlayStyleSetting.default
    var noticeDismissedLocally = false

    /// Fired when visibility, layout mode, or live text/phase changes.
    var onLayoutChange: (() -> Void)?

    private var barTargets: [Float] = Array(repeating: 0, count: barCount)
    private var lastTick: TimeInterval = 0
    private var dismissedNotice: DismissedNoticeFingerprint?

    private struct DismissedNoticeFingerprint: Equatable {
        var instanceId: String
        var code: String
        var detail: String?
    }

    var phase: String { snapshot.phase }
    var voiceActive: Bool { snapshot.voiceActive }
    var noticeVisible: Bool {
        !noticeDismissedLocally && !snapshot.noticeCleared && snapshot.noticeCode != nil
    }
    var isRecordingLike: Bool {
        switch snapshot.phase {
        case "recording", "streaming", "listening", "locked":
            return true
        default:
            return snapshot.overlayState == "recording"
                || snapshot.overlayState == "streaming"
                || snapshot.overlayState == "locked"
        }
    }

    var isWorking: Bool {
        switch snapshot.phase {
        case "transcribing", "processing", "working":
            return true
        default:
            return snapshot.overlayState == "transcribing"
                || snapshot.overlayState == "processing"
                || snapshot.overlayState == "working"
        }
    }

    var overlayHidesDictationHud: Bool {
        OverlayStyleSetting.hidesDictationHud(overlayStyle)
    }

    var isNoticePhase: Bool {
        snapshot.phase == "notice"
            || snapshot.phase == "live_notice"
            || snapshot.overlayState == "notice"
            || snapshot.overlayState == "live_notice"
    }

    /// HUD stays on screen while dictation, voice mode, a notice, or secure
    /// input is active. Idle, hidden, cancelled, dismissed notice phases, and
    /// `overlay_style == "none"` hide ordinary dictation chrome.
    var shouldShowHud: Bool {
        if snapshot.voiceActive { return true }
        if noticeVisible { return true }
        if snapshot.secureInput { return true }
        if overlayHidesDictationHud { return false }
        if noticeDismissedLocally && isNoticePhase && !isRecordingLike && !isWorking {
            return false
        }
        let phase = snapshot.phase
        if phase.isEmpty || phase == "idle" || phase == "hidden" || phase == "cancelled" {
            return false
        }
        if snapshot.overlayState == "cancelled" { return false }
        return true
    }

    var previewText: String {
        if let partial = snapshot.partialText, !partial.isEmpty { return partial }
        if let finalText = snapshot.finalText, !finalText.isEmpty { return finalText }
        return ""
    }

    var translatedText: String {
        snapshot.translated ?? ""
    }

    var hudContent: HudContent {
        if !shouldShowHud { return .hidden }
        if snapshot.voiceActive { return .voice }
        if snapshot.secureInput { return .secure }
        if noticeVisible && !isRecordingLike && !isWorking && previewText.isEmpty {
            return .notice
        }
        if isWorking && previewText.isEmpty && translatedText.isEmpty {
            return .working
        }
        if !previewText.isEmpty || !translatedText.isEmpty {
            return .live
        }
        return .recording
    }

    /// Waveform bars tick while recording/locked. Voice Mode uses the orb
    /// timeline instead, and only while speech or mic energy is present.
    var waveformAnimating: Bool {
        guard shouldShowHud else { return false }
        if snapshot.voiceActive { return false }
        if snapshot.secureInput { return false }
        if isWorking { return false }
        if noticeVisible && !isRecordingLike { return false }
        return isRecordingLike
    }

    /// Voice orb pulse/halo runs at 30–60 Hz only while speaking, TTS, or
    /// mic RMS is above the silence floor. Quiet or paused Voice Mode stays still.
    var voiceOrbAnimating: Bool {
        guard shouldShowHud, snapshot.voiceActive, !snapshot.voicePaused else { return false }
        return snapshot.voiceSpeaking || snapshot.ttsSpeaking || micRMS > 0.015
    }

    var noticeTitle: String {
        NoticeTitles.title(for: snapshot.noticeCode, language: t.language)
    }

    var modeBadgeLabels: [String] {
        var labels: [String] = []
        if let profile = snapshot.profile, !profile.isEmpty {
            labels.append(profile)
        }
        if let lang = snapshot.lang, !lang.isEmpty {
            labels.append(lang)
        }
        if snapshot.phase == "locked" || snapshot.overlayState == "locked" {
            labels.append(t("Locked"))
        }
        return labels
    }

    func apply(settings: SettingsPayload) {
        appearance.apply(settings)
        overlayPosition = OverlayPlacement.parse(settings.overlayPosition)
        overlayStyle = OverlayStyleSetting.parse(settings.overlayStyle)
        notifyLayoutChange()
    }

    func dismissNoticeLocally() {
        guard noticeVisible else { return }
        noticeDismissedLocally = true
        dismissedNotice = currentNoticeFingerprint()
        notifyLayoutChange()
    }

    var workingLabel: String {
        switch snapshot.phase {
        case "processing":
            return t("Processing")
        case "working" where snapshot.overlayState == "processing":
            return t("Processing")
        default:
            return t("Transcribing")
        }
    }

    var voiceStatusLabel: String {
        if snapshot.voicePaused { return t("Paused") }
        if snapshot.voiceSpeaking || snapshot.ttsSpeaking { return t("Speaking") }
        if snapshot.voiceStatus == "thinking" { return t("Thinking") }
        if snapshot.voiceActive { return t("Listening") }
        return snapshot.voiceStatus.map { t.mode($0) } ?? t("Voice")
    }

    var menuPhaseLabel: String? {
        if snapshot.phase == "locked" { return t("Recording (Locked)") }
        if isRecordingLike { return t("Recording") }
        if isWorking { return workingLabel }
        if snapshot.voiceActive { return voiceStatusLabel }
        return nil
    }

    /// Apply a revisioned envelope. A new `instance_id` resets the revision
    /// cursor. Same-instance snapshots with `revision < lastRevision` are
    /// ignored; other events with `revision <= lastRevision` are ignored.
    @discardableResult
    func apply(envelope: UiEventEnvelope) -> Bool {
        if case .snapshot(let snap) = envelope.event {
            let incomingInstance = snap.instanceId.isEmpty ? envelope.instanceId : snap.instanceId
            if incomingInstance == instanceId, !instanceId.isEmpty, snap.revision < lastRevision {
                return false
            }
            apply(snapshot: snap)
            notifyLayoutChange()
            return true
        }
        if envelope.instanceId != instanceId {
            instanceId = envelope.instanceId
            lastRevision = 0
            snapshot = .idle(instanceId: envelope.instanceId)
        } else if envelope.revision <= lastRevision {
            return false
        }
        lastRevision = envelope.revision
        snapshot.instanceId = envelope.instanceId
        snapshot.revision = envelope.revision
        snapshot.generation = envelope.generation
        apply(event: envelope.event)
        notifyLayoutChange()
        return true
    }

    func apply(snapshot snap: UiSnapshot) {
        snapshot = snap
        instanceId = snap.instanceId
        lastRevision = snap.revision
        reconcileNoticeDismissal()
    }

    func apply(micLevel: MicLevel) {
        let incomingRms = micLevel.rms.isFinite ? max(0, micLevel.rms) : 0
        let incomingPeak = micLevel.peak.isFinite ? max(0, micLevel.peak) : 0
        if snapshot.voiceActive && !isRecordingLike
            && !snapshot.voiceSpeaking && !snapshot.ttsSpeaking
            && incomingRms <= 0.015
        {
            if micRMS == 0 && micPeak == 0 {
                return
            }
            micRMS = 0
            micPeak = 0
            return
        }
        micRMS = incomingRms
        micPeak = incomingPeak
        if hudContent != .voice {
            refreshBarTargets()
        }
    }

    func setConnected(_ value: Bool) {
        connected = value
        if !value {
            snapshot.phase = "idle"
            snapshot.overlayState = nil
            snapshot.partialText = nil
            snapshot.translated = nil
            snapshot.finalText = nil
            snapshot.original = nil
            snapshot.voiceActive = false
            snapshot.secureInput = false
            micRMS = 0
            micPeak = 0
            waveformBars = Array(repeating: 0, count: Self.barCount)
            refreshBarTargets()
        }
        notifyLayoutChange()
    }

    /// Advance exponential smoothing. Call at 60–120 Hz from the HUD.
    func tickWaveform(now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        let dt: Float
        if lastTick == 0 {
            dt = 1 / 90
        } else {
            dt = Float(min(0.05, max(1 / 120, now - lastTick)))
        }
        lastTick = now
        // Time-constant ~80ms so 90 Hz ticks stay smooth without lagging speech.
        let alpha = 1 - exp(-dt / 0.08)
        if waveformBars.count != Self.barCount {
            waveformBars = Array(repeating: 0, count: Self.barCount)
            barTargets = Array(repeating: 0, count: Self.barCount)
        }
        for index in 0..<Self.barCount {
            let current = waveformBars[index]
            let target = barTargets[index]
            waveformBars[index] = current + (target - current) * alpha
        }
    }

    private func apply(event: UiEvent) {
        switch event {
        case .snapshot(let snap):
            snapshot = snap
        case .phase(let phase, let profile, let lang, let overlayState):
            snapshot.phase = phase
            snapshot.profile = profile
            snapshot.lang = lang
            snapshot.overlayState = overlayState
            if phase == "idle" || phase == "cancelled" {
                clearTranscript()
            }
        case .micLevel(let rms, let peak):
            apply(micLevel: MicLevel(rms: rms, peak: peak))
        case .partialText(let text, let translated):
            snapshot.partialText = text
            if let translated {
                snapshot.translated = translated
            }
        case .finalText(let text, let original):
            snapshot.finalText = text
            snapshot.original = original
            snapshot.partialText = nil
            snapshot.translated = nil
        case .notice(let code, let level, let detail, let cleared):
            if cleared {
                snapshot.noticeCode = nil
                snapshot.noticeLevel = nil
                snapshot.noticeDetail = nil
                snapshot.noticeCleared = true
                clearNoticeDismissal()
            } else {
                snapshot.noticeCode = code
                snapshot.noticeLevel = level
                snapshot.noticeDetail = detail
                snapshot.noticeCleared = false
                reconcileNoticeDismissal()
            }
        case .secureInput(let active):
            snapshot.secureInput = active
        case .ttsState(let speaking):
            snapshot.ttsSpeaking = speaking
            snapshot.voiceSpeaking = speaking
        case .voiceState(let active, let mode, let paused, let speaking, let status):
            snapshot.voiceActive = active
            snapshot.voiceMode = mode
            snapshot.voicePaused = paused
            snapshot.voiceSpeaking = speaking
            snapshot.voiceStatus = status
        case .hermesApproval(let pendingCount, let approvalId, let summary):
            snapshot.hermesPendingCount = pendingCount
            snapshot.hermesApprovalId = approvalId
            snapshot.hermesSummary = summary
        case .settingsChanged, .openWindow(_, _), .historyChanged, .noticesChanged,
             .voiceUiChanged, .modelStateChanged, .modelDownloadProgress(_, _, _):
            break
        }
        if !isRecordingLike {
            micRMS *= 0.4
            micPeak *= 0.4
        }
        refreshBarTargets()
    }

    private func clearTranscript() {
        snapshot.partialText = nil
        snapshot.translated = nil
        snapshot.finalText = nil
        snapshot.original = nil
    }

    private func refreshBarTargets() {
        let energy: Float
        if isRecordingLike || snapshot.voiceActive {
            let rms = min(1, micRMS * 3.4)
            let peak = min(1, micPeak * 1.15)
            energy = min(1, max(rms, peak * 0.72))
        } else {
            energy = 0
        }
        let shaped = pow(energy, 0.7)
        for index in 0..<Self.barCount {
            let center = Float(Self.barCount - 1) / 2
            let distance = abs(Float(index) - center) / max(center, 1)
            let envelope = 1 - distance * 0.38
            let wobble = 0.82 + 0.18 * sin(Float(index) * 1.7 + micPeak * 9)
            barTargets[index] = max(0, min(1, shaped * envelope * wobble))
        }
    }

    private func currentNoticeFingerprint() -> DismissedNoticeFingerprint? {
        guard let code = snapshot.noticeCode, !code.isEmpty else { return nil }
        return DismissedNoticeFingerprint(
            instanceId: instanceId.isEmpty ? snapshot.instanceId : instanceId,
            code: code,
            detail: snapshot.noticeDetail
        )
    }

    private func reconcileNoticeDismissal() {
        if snapshot.noticeCleared || snapshot.noticeCode == nil {
            clearNoticeDismissal()
            return
        }
        guard let dismissed = dismissedNotice, let current = currentNoticeFingerprint() else {
            noticeDismissedLocally = false
            return
        }
        noticeDismissedLocally = dismissed == current
        if !noticeDismissedLocally {
            dismissedNotice = nil
        }
    }

    private func clearNoticeDismissal() {
        noticeDismissedLocally = false
        dismissedNotice = nil
    }

    private func notifyLayoutChange() {
        onLayoutChange?()
    }
}
