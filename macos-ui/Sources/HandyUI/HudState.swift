import Foundation
import Observation

/// Which HUD chrome the overlay should draw for the current snapshot.
enum HudContent: Equatable, Sendable {
    case hidden
    case voice
    case secure
    case notice
    case working
    case completed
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
    private var secureDismissed = false
    private(set) var recordingStart: Date?

    /// Fired when visibility, layout mode, or live text/phase changes.
    var onLayoutChange: (() -> Void)?

    @ObservationIgnored private var barTargets = Array(repeating: Float.zero, count: barCount)
    @ObservationIgnored private var lastTick: TimeInterval = 0
    @ObservationIgnored private var noiseFloor: Float = 0.009
    @ObservationIgnored private var completionTask: Task<Void, Never>?
    private(set) var showingCompletion = false
    private(set) var waveformInterval: TimeInterval?
    var motionEnabled = true {
        didSet { if !motionEnabled { resetWaveform() } }
    }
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
        if snapshot.secureInput { return !secureDismissed }
        if noticeVisible { return true }
        if overlayHidesDictationHud { return false }
        if showingCompletion { return true }
        if snapshot.phase == "completed" { return false }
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
        if showingCompletion && !noticeVisible { return .completed }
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
        guard motionEnabled, shouldShowHud else { return false }
        if snapshot.voiceActive { return false }
        if snapshot.secureInput { return false }
        if isWorking { return false }
        if noticeVisible && !isRecordingLike { return false }
        return isRecordingLike
    }

    var voiceOrbAnimating: Bool {
        guard motionEnabled, snapshot.voiceActive, !snapshot.voicePaused else { return false }
        return snapshot.voiceSpeaking || snapshot.ttsSpeaking || micRMS > 0
    }

    var noticeTitle: String {
        NoticeTitles.title(for: snapshot.noticeCode, language: t.language)
    }

    var modeBadgeLabels: [String] {
        var labels: [String] = []
        if let profile = snapshot.profile, !profile.isEmpty {
            labels.append(profile)
        }
        let translating = !translatedText.isEmpty || snapshot.dictation?.translateToEnglish == true
        if let lang = snapshot.lang, !lang.isEmpty, lang != "auto" {
            let source = lang.uppercased()
            labels.append(translating && source != "EN" && !source.contains("→") ? source + "→EN" : source)
        } else if translating {
            labels.append(translatedText.isEmpty ? "→EN" : "RU→EN")
        }
        if snapshot.dictation?.postProcess ?? (snapshot.recordingBinding == "transcribe_with_post_process") {
            labels.append(t("Post-Edit"))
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
        if overlayHidesDictationHud { cancelCompletion() }
        if !waveformAnimating { resetWaveform() }
        notifyLayoutChange()
    }

    func dismissNoticeLocally() {
        guard noticeVisible else { return }
        noticeDismissedLocally = true
        dismissedNotice = currentNoticeFingerprint()
        notifyLayoutChange()
    }

    var polishing: Bool {
        snapshot.phase == "processing" || snapshot.overlayState == "processing"
    }

    var workingLabel: String {
        guard polishing else { return t("Transcribing") }
        return snapshot.dictation?.editor == true ? t("Polishing with Editor…") : t("Post-Processing")
    }

    var showLocalBadge: Bool {
        polishing && snapshot.dictation?.local == true
    }

    func dismissSecureWarning() {
        secureDismissed = true
        notifyLayoutChange()
    }

    private func updateRecordingStart() {
        guard isRecordingLike else {
            recordingStart = nil
            return
        }
        if let ms = snapshot.dictation?.startedAtMs {
            recordingStart = Date(timeIntervalSince1970: Double(ms) / 1000)
        } else if recordingStart == nil {
            recordingStart = .now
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
            resetAudio()
            cancelCompletion()
            instanceId = envelope.instanceId
            lastRevision = 0
            snapshot = .idle(instanceId: envelope.instanceId)
            secureDismissed = false
            recordingStart = nil
        } else if envelope.revision <= lastRevision {
            return false
        }
        lastRevision = envelope.revision
        if snapshot.generation != envelope.generation {
            resetAudio()
            cancelCompletion()
        } else {
            switch envelope.event {
            case .voiceDraft, .voiceUiChanged, .modelStateChanged, .modelDownloadProgress,
                 .historyChanged, .noticesChanged, .settingsChanged, .openWindow:
                return true
            case .micLevel(let rms, let peak):
                apply(micLevel: MicLevel(rms: rms, peak: peak))
                return true
            default:
                break
            }
        }
        snapshot.instanceId = envelope.instanceId
        snapshot.revision = envelope.revision
        snapshot.generation = envelope.generation
        apply(event: envelope.event)
        notifyLayoutChange()
        return true
    }

    func apply(snapshot snap: UiSnapshot) {
        if !snap.secureInput || snap.instanceId != instanceId { secureDismissed = false }
        if snap.generation != snapshot.generation || snap.instanceId != instanceId {
            recordingStart = nil
            resetAudio()
        }
        cancelCompletion()
        snapshot = snap
        updateRecordingStart()
        instanceId = snap.instanceId
        lastRevision = snap.revision
        reconcileNoticeDismissal()
        if !waveformAnimating { resetWaveform() }
    }

    func apply(micLevel: MicLevel) {
        let incomingRms = micLevel.rms.isFinite ? max(0, micLevel.rms) : 0
        let incomingPeak = micLevel.peak.isFinite ? max(0, micLevel.peak) : 0
        // Learn sustained room tone slowly; isolated speech peaks must not raise the gate.
        let sample = min(incomingRms, 0.04)
        noiseFloor += (sample - noiseFloor) * (sample < noiseFloor ? 0.12 : 0.025)
        let audible = incomingRms > max(0.006, noiseFloor * 1.45)
        let rms = audible ? incomingRms : 0
        let peak = audible ? incomingPeak : 0
        if micRMS != rms { micRMS = rms }
        if micPeak != peak { micPeak = peak }
        guard waveformAnimating else { return }
        let energy = min(1, max((rms - noiseFloor) * 3.4, peak * 0.828))
        if energy <= 0 && waveformInterval == nil && waveformBars[Self.barCount / 2] == 0 { return }
        refreshBarTargets(energy: max(0, energy))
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
            secureDismissed = false
            recordingStart = nil
            snapshot.dictation = nil
            snapshot.noticeCode = nil
            snapshot.noticeCleared = true
            cancelCompletion()
            resetAudio()
        }
        notifyLayoutChange()
    }

    func tickWaveform(now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        guard let interval = waveformInterval else { return }
        let dt = Float(lastTick == 0 ? interval : min(0.1, max(0, now - lastTick)))
        lastTick = now
        let alpha = 1 - exp(-dt / 0.08)
        var settling = false
        InterfacePerformance.measure("Waveform tick", budget: InterfacePerformance.mainThreadBudget) {
            Self.interpolate(&waveformBars, toward: barTargets, alpha: alpha, settling: &settling)
        }
        if !settling {
            waveformInterval = nil
            lastTick = 0
        }
    }

    private static func interpolate(_ bars: inout [Float], toward targets: [Float], alpha: Float, settling: inout Bool) {
        for index in bars.indices {
            let delta = targets[index] - bars[index]
            if abs(delta) > 0.005 {
                bars[index] += delta * alpha
                settling = true
            } else {
                bars[index] = targets[index]
            }
        }
    }

    private func resetAudio() {
        micRMS = 0
        micPeak = 0
        noiseFloor = 0.009
        resetWaveform()
    }

    private func resetWaveform() {
        guard waveformInterval != nil || waveformBars.contains(where: { $0 != 0 }) else { return }
        waveformInterval = nil
        lastTick = 0
        waveformBars = Array(repeating: 0, count: Self.barCount)
    }

    private func cancelCompletion() {
        completionTask?.cancel()
        completionTask = nil
        showingCompletion = false
    }

    private func showCompletion() {
        cancelCompletion()
        guard !overlayHidesDictationHud, !noticeVisible, !snapshot.secureInput, !voiceActive else { return }
        showingCompletion = true
        completionTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(550))
            guard !Task.isCancelled, let self else { return }
            showingCompletion = false
            completionTask = nil
            notifyLayoutChange()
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
            if phase == "completed" {
                showCompletion()
            } else if phase != "idle" && phase != "hidden" || overlayState == "cancelled" {
                cancelCompletion()
            }
            if phase == "idle" || phase == "cancelled" || phase == "hidden" || phase == "completed" {
                clearTranscript()
                snapshot.dictation = nil
            }
            updateRecordingStart()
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
            if !active { secureDismissed = false }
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
             .voiceUiChanged, .voiceDraft, .modelStateChanged, .modelDownloadProgress(_, _, _):
            break
        }
        if noticeVisible || snapshot.secureInput || voiceActive { cancelCompletion() }
        if !waveformAnimating { resetWaveform() }
    }

    private func clearTranscript() {
        snapshot.partialText = nil
        snapshot.translated = nil
        snapshot.finalText = nil
        snapshot.original = nil
    }

    private func refreshBarTargets(energy: Float) {
        let shaped = pow(energy, 0.7)
        var changing = false
        for index in 0..<Self.barCount {
            let center = Float(Self.barCount - 1) / 2
            let distance = abs(Float(index) - center) / max(center, 1)
            let envelope = 1 - distance * 0.38
            let wobble = 0.82 + 0.18 * sin(Float(index) * 1.7 + micPeak * 9)
            barTargets[index] = max(0, min(1, shaped * envelope * wobble))
            changing = changing || abs(waveformBars[index] - barTargets[index]) > 0.005
        }
        if changing {
            waveformInterval = energy > 0.35 ? 1 / 60 : 1 / 30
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
