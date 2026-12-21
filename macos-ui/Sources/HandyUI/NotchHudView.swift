import SwiftUI

/// Dark translucent capsule / notch HUD matching Handy's overlay language:
/// pink accent waveform, live partial + translation, phase chrome, voice controls.
struct NotchHudView: View {
    @Bindable var state: HudState
    let client: ControlApiClient
    @Bindable var chrome: NotchChrome
    var onOpenWindow: (@MainActor (String) -> Void)? = nil
    var snapshotDate: Date? = nil
    @Environment(\.roseMotion) private var motion
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @ViewState private var hovering = false
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver

    private var controlsVisible: Bool { hovering || voiceOver || motion.snapshot }

    private var t: L10n { state.appearance.strings }
    private let accent = RoseGlass.rose
    private let hairline = Color.white.opacity(0.10)
    private let muted = Color.white.opacity(0.62)

    var body: some View {
        hud
            .contentShape(Rectangle())
            .onHover { hovering = $0 }
            .environment(\.colorScheme, .dark)
            .handyAppearance(state.appearance, darkHUD: true)
    }

    private var hud: some View {
        ZStack {
            hudContent
                .id(state.hudContent)
                .transition(motion.enabled && state.motionEnabled ? .opacity : .identity)
        }
        .animation(state.motionEnabled ? motion.snappy : nil, value: state.hudContent)
        .clipped()
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: chrome.hasNotch ? .bottom : .center)
        .padding(.top, chrome.hasNotch ? chrome.notchInset : 0)
        .background {
            if chrome.hasNotch {
                UnevenRoundedRectangle(
                    topLeadingRadius: 0,
                    bottomLeadingRadius: 18,
                    bottomTrailingRadius: 18,
                    topTrailingRadius: 0
                )
                .fill(RosePalette.color(0x050507))
            } else {
                let radius = state.hudContent == .live ? HudGlass.liveCornerRadius : 24
                Color.clear
                    .hudGlass(in: RoundedRectangle(cornerRadius: radius, style: .continuous),
                              reduceTransparency: reduceTransparency)
                    .animation(state.motionEnabled ? motion.snappy : nil, value: radius)
            }
        }
    }

    @ViewBuilder
    private var hudContent: some View {
        switch state.hudContent {
        case .hidden:
            EmptyView()
        case .voice:
            voicePill
        case .secure:
            securePill
        case .notice:
            noticePill
        case .working:
            workingPill
        case .completed:
            Image(systemName: "checkmark")
                .font(.headline.bold())
                .foregroundStyle(.white)
                .frame(height: 40)
                .accessibilityLabel(t("Completed"))
        case .live:
            livePanel
        case .recording:
            recordingPill
        }
    }

    private var recordingPill: some View {
        HStack(spacing: 8) {
            recordingDot
            waveform
            modeBadges
            cancelButton
        }
        .padding(.horizontal, 12)
        .frame(height: 40)
    }

    private var workingPill: some View {
        HStack(spacing: 8) {
            workingIndicator
            workingDescription
            Spacer(minLength: 0)
            cancelButton
        }
        .padding(.horizontal, 12)
        .frame(height: 40)
    }

    @ViewBuilder
    private var workingDescription: some View {
        Text(state.workingLabel)
            .font(.callout.weight(.medium))
            .foregroundStyle(muted)
            .lineLimit(1)
            .minimumScaleFactor(0.85)
        if state.showLocalBadge { modeBadge(t("Local"), isProfile: false) }
    }

    private var recordingDot: some View {
        RoseStatusDot(color: accent, active: state.motionEnabled && state.isRecordingLike, size: 7)
    }

    @ViewBuilder
    private var workingIndicator: some View {
        if motion.enabled && state.motionEnabled {
            ProgressView()
                .controlSize(.small)
                .tint(accent)
        } else {
            Image(systemName: "arrow.clockwise")
                .foregroundStyle(accent)
        }
    }

    private var livePanel: some View {
        VStack(alignment: .leading, spacing: 0) {
            HudTranscript(state: state)
            Divider().overlay(hairline)
            HStack(spacing: 8) {
                if state.isWorking {
                    workingIndicator
                    workingDescription
                } else {
                    recordingDot
                    waveform
                    modeBadges
                }
                Spacer(minLength: 0)
                if let start = state.recordingStart {
                    RecordingElapsed(start: start, referenceDate: snapshotDate)
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(muted)
                        .fixedSize()
                }
                if state.noticeVisible {
                    noticeBadge
                }
                cancelButton
            }
            .padding(.horizontal, 12)
            .frame(height: 40)
        }
    }

    private var noticePill: some View {
        Button {
            state.dismissNoticeLocally()
        } label: {
            HStack(spacing: 7) {
                noticeBadge
                Text(state.noticeTitle)
                    .font(.callout.weight(.medium))
                    .foregroundStyle(.white)
                    .lineLimit(1)
                    .minimumScaleFactor(0.80)
            }
            .padding(.horizontal, 13)
            .frame(height: 40)
        }
        .buttonStyle(.plain)
        .help(t("Dismiss notice"))
        .accessibilityLabel(state.noticeTitle)
    }

    private var securePill: some View {
        Button { state.dismissSecureWarning() } label: {
            HStack(spacing: 8) {
                Image(systemName: "lock.fill")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(RoseGlass.amber)
                Text(t("Secure Input"))
                    .font(.callout.weight(.medium))
                    .foregroundStyle(.white)
            }
            .padding(.horizontal, 14)
            .frame(height: 40)
        }
        .buttonStyle(.plain)
        .help(t("Dismiss notice"))
        .accessibilityLabel(t("Secure Input"))
    }

    private var voicePill: some View {
        HStack(spacing: 10) {
            Button {
                openVoiceCanvas()
            } label: {
                HudVoiceOrb(state: state)
            }
            .buttonStyle(.plain)
            .help(t("Open Voice Canvas"))
            .accessibilityLabel(t("Open Voice Canvas"))
            VStack(alignment: .leading, spacing: 1) {
                Text(state.voiceStatusLabel)
                    .font(.callout.weight(.semibold))
                    .foregroundStyle(.white)
                Text(t.mode(state.snapshot.voiceMode))
                    .font(.caption2)
                    .foregroundStyle(muted)
                    .lineLimit(1)
                    .minimumScaleFactor(0.85)
                    .contentTransition(motion.enabled ? .interpolate : .identity)
                    .animation(motion.snappy, value: state.snapshot.voiceMode)
            }
            Spacer(minLength: 0)
            if state.snapshot.hermesPendingCount > 0 {
                Button {
                    openVoiceCanvas()
                } label: {
                    HStack(spacing: 3) {
                        Text("\(state.snapshot.hermesPendingCount)")
                        Image(systemName: "bolt.fill")
                    }
                        .font(.system(size: 10, weight: .bold))
                        .foregroundStyle(.black)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 3)
                        .frame(minWidth: 26, minHeight: 26)
                        .background(Capsule().fill(RoseGlass.amber))
                }
                .buttonStyle(.plain)
                .help(state.snapshot.hermesSummary ?? t("Hermes approval pending"))
                .accessibilityLabel(t("Hermes approval pending") + ", \(state.snapshot.hermesPendingCount)")
            }
            HudGlassIconButton(
                systemName: state.snapshot.voicePaused ? "play.fill" : "pause.fill",
                accessibilityLabel: state.snapshot.voicePaused ? t("Resume conversation") : t("Pause conversation"),
                size: 28,
                reduceTransparency: reduceTransparency
            ) {
                Task {
                    if state.snapshot.voicePaused {
                        _ = try? await client.resumeConversation()
                    } else {
                        _ = try? await client.pauseConversation()
                    }
                }
            }
            HudGlassIconButton(
                systemName: "xmark",
                accessibilityLabel: t("Stop Voice Mode"),
                size: 28,
                reduceTransparency: reduceTransparency
            ) {
                Task { _ = try? await client.stopConversation() }
            }
            .opacity(controlsVisible ? 1 : 0.28)
            .animation(motion.snappy, value: controlsVisible)
        }
        .padding(.horizontal, 10)
        .frame(height: 48)
    }

    private func openVoiceCanvas() {
        if let onOpenWindow {
            onOpenWindow("voice-canvas")
        } else {
            Task { try? await client.openWindow(target: "voice-canvas") }
        }
    }

    private var waveform: some View {
        HudWaveform(state: state)
    }

    private var modeBadges: some View {
        let labels = state.modeBadgeLabels
        return Group {
            if !labels.isEmpty {
                HStack(spacing: 4) {
                    ForEach(Array(labels.enumerated()), id: \.offset) { index, label in
                        ZStack {
                            modeBadge(label, isProfile: index == 0 && label == state.snapshot.profile)
                                .id(label)
                                .transition(badgeTransition)
                        }
                        .transition(badgeTransition)
                    }
                }
                .transition(badgeTransition)
            }
        }
        .animation(motion.snappy, value: labels)
    }

    private var badgeTransition: AnyTransition {
        motion.enabled ? .opacity.combined(with: .scale(scale: 0.92)) : .identity
    }

    @ViewBuilder
    private func modeBadge(_ label: String, isProfile: Bool) -> some View {
        if isProfile {
            RosePillChip(text: label).frame(maxWidth: 96)
        } else {
            Text(label)
                .font(.system(size: 10, weight: .semibold))
                .lineLimit(1)
                .minimumScaleFactor(0.8)
                .foregroundStyle(muted)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(Capsule().fill(Color.white.opacity(0.08)))
        }
    }

    private var cancelButton: some View {
        HudGlassIconButton(
            systemName: "xmark",
            accessibilityLabel: t("Cancel dictation"),
            size: 26,
            reduceTransparency: reduceTransparency
        ) {
            Task { _ = try? await client.cancel() }
        }
        .opacity(controlsVisible ? 1 : 0.28)
        .animation(motion.snappy, value: controlsVisible)
    }

    private var noticeBadge: some View {
        Image(systemName: state.snapshot.noticeLevel == "warning" ? "exclamationmark.triangle.fill" : "xmark.octagon.fill")
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(state.snapshot.noticeLevel == "warning" ? RoseGlass.amber : Color.red.opacity(0.9))
            .accessibilityLabel(t(state.snapshot.noticeLevel == "warning" ? "Warning" : "Error") + ": " + state.noticeTitle)
    }
}

private struct HudWaveform: View {
    let state: HudState
    @Environment(\.roseMotion) private var motion

    var body: some View {
        let bars = state.waveformBars
        Canvas { context, size in
            for (index, bar) in bars.enumerated() {
                let height = 3 + CGFloat(bar) * 15
                let rect = CGRect(x: CGFloat(index) * 7, y: (size.height - height) / 2, width: 4, height: height)
                context.fill(Path(roundedRect: rect, cornerRadius: 2), with: .color(RoseGlass.rose))
            }
        }
        .frame(width: 60, height: 18)
        .background {
            if motion.enabled, state.waveformAnimating, let interval = state.waveformInterval {
                TimelineView(.animation(minimumInterval: interval)) { tick in
                    Color.clear.onChange(of: tick.date, initial: true) { _, _ in
                        state.tickWaveform()
                    }
                }
            }
        }
        .accessibilityHidden(true)
    }
}

private struct HudVoiceOrb: View {
    let state: HudState
    @Environment(\.roseMotion) private var motion

    var body: some View {
        if motion.enabled && state.voiceOrbAnimating {
            TimelineView(.animation(minimumInterval: state.micRMS > 0.1 ? 1 / 60 : 1 / 30)) { tick in
                orb(pulse: 0.5 + 0.5 * sin(tick.date.timeIntervalSinceReferenceDate * 4.2))
            }
        } else {
            orb(pulse: 0)
        }
    }

    private func orb(pulse: CGFloat) -> some View {
        let paused = state.snapshot.voicePaused
        let speaking = state.snapshot.voiceSpeaking || state.snapshot.ttsSpeaking
        let energy = paused || !motion.enabled || !state.motionEnabled ? 0 : min(1, CGFloat(state.micRMS) * 3.4)
        let accent = RoseGlass.rose
        return Canvas { context, size in
            let center = CGPoint(x: size.width / 2, y: size.height / 2)
            if !paused, energy > 0 || speaking {
                let halo = 13 + energy * 6 + pulse * 3
                let haloRect = CGRect(x: center.x - halo, y: center.y - halo, width: halo * 2, height: halo * 2)
                context.fill(
                    Path(ellipseIn: haloRect),
                    with: .color((speaking ? accent : RoseGlass.cyan).opacity(0.22 + Double(pulse) * 0.18))
                )
            }
            let coreRect = CGRect(x: center.x - 14, y: center.y - 14, width: 28, height: 28)
            let colors: [Color]
            if paused {
                colors = [Color.gray.opacity(0.9), Color.gray.opacity(0.4)]
            } else if speaking {
                colors = [Color(red: 1, green: 0.89, blue: 0.95), accent, Color.purple]
            } else {
                colors = [Color(red: 0.88, green: 0.97, blue: 1), RoseGlass.cyan, Color.blue]
            }
            context.fill(
                Path(ellipseIn: coreRect),
                with: .radialGradient(
                    Gradient(colors: colors),
                    center: CGPoint(x: coreRect.minX + 8, y: coreRect.minY + 8),
                    startRadius: 1,
                    endRadius: 18
                )
            )
            context.stroke(Path(ellipseIn: coreRect), with: .color(Color.white.opacity(0.18)), lineWidth: 1)
        }
        .frame(width: 32, height: 32)
        .accessibilityHidden(true)
    }
}

private struct HudTranscript: View {
    let state: HudState
    @Environment(\.roseMotion) private var motion
    @ViewState private var position = ScrollPosition(edge: .bottom)
    @ViewState private var fade: CGFloat = 0

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 4) {
                if !state.previewText.isEmpty {
                    Text(state.previewText)
                        .font(.body.italic())
                        .foregroundStyle(.white)
                }
                if !state.translatedText.isEmpty {
                    Text(state.translatedText)
                        .font(.callout)
                        .foregroundStyle(.white.opacity(0.62))
                }
                if state.noticeVisible, let detail = state.snapshot.noticeDetail, !detail.isEmpty {
                    Text(detail)
                        .font(.caption)
                        .foregroundStyle(.white.opacity(0.62))
                        .lineLimit(2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .scrollPosition($position)
        .defaultScrollAnchor(.top, for: .alignment)
        .scrollIndicators(.hidden)
        .onScrollGeometryChange(for: CGFloat.self) { geometry in
            geometry.contentSize.height
        } action: { old, new in
            guard new != old else { return }
            withAnimation(old > 0 && state.motionEnabled ? motion.progress : nil) {
                position.scrollTo(edge: .bottom)
            }
        }
        .onScrollGeometryChange(for: CGFloat.self) { geometry in
            min(1, max(0, (geometry.contentOffset.y + geometry.contentInsets.top) / 18))
        } action: { _, amount in
            fade = amount
        }
        .mask {
            LinearGradient(stops: [
                .init(color: .black.opacity(1 - fade), location: 0),
                .init(color: .black, location: 0.22),
                .init(color: .black, location: 1),
            ], startPoint: .top, endPoint: .bottom)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }
}
