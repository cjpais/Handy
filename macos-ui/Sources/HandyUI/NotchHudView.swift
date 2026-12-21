import SwiftUI

/// Dark translucent capsule / notch HUD matching Handy's overlay language:
/// pink accent waveform, live partial + translation, phase chrome, voice controls.
struct NotchHudView: View {
    @Bindable var state: HudState
    let client: ControlApiClient
    @Bindable var chrome: NotchChrome
    var onOpenWindow: (@MainActor (String) -> Void)? = nil
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    private let accent = Color(red: 0.949, green: 0.549, blue: 0.733)
    private let hairline = Color.white.opacity(0.10)
    private let muted = Color.white.opacity(0.62)

    var body: some View {
        Group {
            if state.hudContent == .voice, state.voiceOrbAnimating, !reduceMotion {
                TimelineView(.animation(minimumInterval: 1 / 45, paused: false)) { timeline in
                    hud(orbDate: timeline.date)
                }
            } else if state.waveformAnimating, !reduceMotion {
                TimelineView(.animation(minimumInterval: 1 / 90, paused: false)) { timeline in
                    hud(orbDate: nil)
                        .onChange(of: timeline.date) { _, date in
                            state.tickWaveform(now: date.timeIntervalSinceReferenceDate)
                        }
                        .onAppear {
                            state.tickWaveform(now: timeline.date.timeIntervalSinceReferenceDate)
                        }
                }
            } else {
                hud(orbDate: nil)
            }
        }
        .preferredColorScheme(.dark)
    }

    @ViewBuilder
    private func hud(orbDate: Date?) -> some View {
        HudGlassContainer(enabled: !chrome.hasNotch && !reduceTransparency) {
            Group {
                switch state.hudContent {
                case .hidden:
                    EmptyView()
                case .voice:
                    voicePill(orbDate: orbDate)
                case .secure:
                    securePill
                case .notice:
                    noticePill
                case .working:
                    workingPill
                case .live:
                    livePanel
                case .recording:
                    recordingPill
                }
            }
        }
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
                .fill(Color.black)
            }
        }
    }

    private var recordingPill: some View {
        HStack(spacing: 8) {
            Circle()
                .fill(accent)
                .frame(width: 7, height: 7)
                .shadow(color: accent.opacity(0.55), radius: 4)
            waveform
            modeBadges
            cancelButton
        }
        .padding(.horizontal, 12)
        .frame(height: 40)
        .modifier(ExternalPillGlass(hasNotch: chrome.hasNotch, reduceTransparency: reduceTransparency, shape: Capsule()))
    }

    private var workingPill: some View {
        HStack(spacing: 8) {
            ProgressView()
                .controlSize(.small)
                .tint(accent)
            Text(state.workingLabel)
                .font(.callout.weight(.medium))
                .foregroundStyle(muted)
            Spacer(minLength: 0)
            cancelButton
        }
        .padding(.horizontal, 12)
        .frame(height: 40)
        .modifier(ExternalPillGlass(hasNotch: chrome.hasNotch, reduceTransparency: reduceTransparency, shape: Capsule()))
    }

    private var livePanel: some View {
        let height = NotchLayout.livePanelHeight(
            preview: state.previewText,
            translated: state.translatedText,
            noticeDetail: state.snapshot.noticeDetail,
            hasBadges: !state.modeBadgeLabels.isEmpty
        )
        let overflowing = NotchLayout.livePanelOverflows(height: height)
        return VStack(alignment: .leading, spacing: 0) {
            previewBlock(overflowing: overflowing)
            Divider().overlay(hairline)
            HStack(spacing: 8) {
                if state.isWorking {
                    ProgressView()
                        .controlSize(.small)
                        .tint(accent)
                    Text(state.workingLabel)
                        .font(.callout.weight(.medium))
                        .foregroundStyle(muted)
                } else {
                    Circle()
                        .fill(accent)
                        .frame(width: 7, height: 7)
                    waveform
                }
                modeBadges
                Spacer(minLength: 0)
                if state.noticeVisible {
                    noticeBadge
                }
                cancelButton
            }
            .padding(.horizontal, 12)
            .frame(height: 40)
        }
        .modifier(
            ExternalPillGlass(
                hasNotch: chrome.hasNotch,
                reduceTransparency: reduceTransparency,
                shape: RoundedRectangle(cornerRadius: HudGlass.liveCornerRadius, style: .continuous)
            )
        )
    }

    private func previewBlock(overflowing: Bool) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 4) {
                if !state.previewText.isEmpty {
                    Text(state.previewText)
                        .font(.body.italic())
                        .foregroundStyle(.white)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                if !state.translatedText.isEmpty {
                    Text(state.translatedText)
                        .font(.callout)
                        .foregroundStyle(muted)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                if state.noticeVisible, let detail = state.snapshot.noticeDetail, !detail.isEmpty {
                    Text(detail)
                        .font(.caption)
                        .foregroundStyle(muted)
                        .lineLimit(2)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .defaultScrollAnchor(overflowing ? .bottom : .top)
        .scrollIndicators(.hidden)
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: overflowing ? .bottomLeading : .topLeading)
        .clipped()
        .mask {
            if overflowing {
                LinearGradient(
                    stops: [
                        .init(color: .clear, location: 0),
                        .init(color: .black, location: 0.16),
                        .init(color: .black, location: 1),
                    ],
                    startPoint: .top,
                    endPoint: .bottom
                )
            } else {
                Color.black
            }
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
            }
            .padding(.horizontal, 13)
            .frame(height: 40)
            .modifier(ExternalPillGlass(hasNotch: chrome.hasNotch, reduceTransparency: reduceTransparency, shape: Capsule()))
        }
        .buttonStyle(.plain)
        .help("Dismiss notice")
        .accessibilityLabel(state.noticeTitle)
    }

    private var securePill: some View {
        HStack(spacing: 8) {
            Image(systemName: "lock.fill")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(Color.orange)
            Text("Secure Input")
                .font(.callout.weight(.medium))
                .foregroundStyle(.white)
        }
        .padding(.horizontal, 14)
        .frame(height: 40)
        .modifier(ExternalPillGlass(hasNotch: chrome.hasNotch, reduceTransparency: reduceTransparency, shape: Capsule()))
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Secure Input")
    }

    private func voicePill(orbDate: Date?) -> some View {
        HStack(spacing: 10) {
            Button {
                openVoiceCanvas()
            } label: {
                voiceOrb(date: orbDate)
            }
            .buttonStyle(.plain)
            .help("Open Voice Canvas")
            .accessibilityLabel("Open Voice Canvas")
            VStack(alignment: .leading, spacing: 1) {
                Text(state.voiceStatusLabel)
                    .font(.callout.weight(.semibold))
                    .foregroundStyle(.white)
                Text(state.snapshot.voiceMode.replacingOccurrences(of: "_", with: " "))
                    .font(.caption2)
                    .foregroundStyle(muted)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
            if state.snapshot.hermesPendingCount > 0 {
                Button {
                    openVoiceCanvas()
                } label: {
                    Text("\(state.snapshot.hermesPendingCount)")
                        .font(.system(size: 10, weight: .bold))
                        .foregroundStyle(.black)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 3)
                        .frame(minWidth: 26, minHeight: 26)
                        .background(Capsule().fill(Color.orange))
                }
                .buttonStyle(.plain)
                .help(state.snapshot.hermesSummary ?? "Hermes approval pending")
                .accessibilityLabel("Hermes approval pending, \(state.snapshot.hermesPendingCount)")
            }
            HudGlassIconButton(
                systemName: state.snapshot.voicePaused ? "play.fill" : "pause.fill",
                accessibilityLabel: state.snapshot.voicePaused ? "Resume conversation" : "Pause conversation",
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
                accessibilityLabel: "Stop Voice Mode",
                size: 28,
                reduceTransparency: reduceTransparency
            ) {
                Task { _ = try? await client.stopConversation() }
            }
        }
        .padding(.horizontal, 10)
        .frame(height: 48)
        .modifier(ExternalPillGlass(hasNotch: chrome.hasNotch, reduceTransparency: reduceTransparency, shape: Capsule()))
    }

    private func openVoiceCanvas() {
        if let onOpenWindow {
            onOpenWindow("voice-canvas")
        } else {
            Task { try? await client.openWindow(target: "voice-canvas") }
        }
    }

    private var waveform: some View {
        let bars = state.waveformBars
        let accent = self.accent
        return Canvas { context, size in
            let count = HudState.barCount
            let barWidth: CGFloat = 4
            let spacing: CGFloat = 3
            let total = CGFloat(count) * barWidth + CGFloat(count - 1) * spacing
            var x = max(0, (size.width - total) / 2)
            for index in 0..<count {
                let value = index < bars.count ? bars[index] : 0
                let height = max(3, min(18, 3 + CGFloat(value) * 15))
                let y = (size.height - height) / 2
                let rect = CGRect(x: x, y: y, width: barWidth, height: height)
                context.fill(
                    Path(roundedRect: rect, cornerRadius: 2),
                    with: .color(accent)
                )
                x += barWidth + spacing
            }
        }
        .frame(width: 60, height: 18)
        .accessibilityHidden(true)
    }

    private func voiceOrb(date: Date?) -> some View {
        let paused = state.snapshot.voicePaused
        let speaking = state.snapshot.voiceSpeaking || state.snapshot.ttsSpeaking
        let energy = paused ? 0 : min(1, CGFloat(state.micRMS) * 3.4)
        let pulse: CGFloat
        if let date, !paused, !reduceMotion {
            pulse = 0.5 + 0.5 * CGFloat(sin(date.timeIntervalSinceReferenceDate * 4.2))
        } else {
            pulse = 0
        }
        return Canvas { context, size in
            let center = CGPoint(x: size.width / 2, y: size.height / 2)
            if !paused, energy > 0 || speaking {
                let halo = 13 + energy * 6 + pulse * 3
                let haloRect = CGRect(
                    x: center.x - halo,
                    y: center.y - halo,
                    width: halo * 2,
                    height: halo * 2
                )
                context.fill(
                    Path(ellipseIn: haloRect),
                    with: .color((speaking ? accent : Color.cyan).opacity(0.22 + Double(pulse) * 0.18))
                )
            }
            let core: CGFloat = 14
            let coreRect = CGRect(
                x: center.x - core,
                y: center.y - core,
                width: core * 2,
                height: core * 2
            )
            let colors: [Color]
            if paused {
                colors = [Color.gray.opacity(0.9), Color.gray.opacity(0.4)]
            } else if speaking {
                colors = [Color(red: 1, green: 0.89, blue: 0.95), accent, Color.purple]
            } else {
                colors = [Color(red: 0.88, green: 0.97, blue: 1), Color(red: 0.41, green: 0.79, blue: 1), Color.blue]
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
            context.stroke(
                Path(ellipseIn: coreRect),
                with: .color(Color.white.opacity(0.18)),
                lineWidth: 1
            )
        }
        .frame(width: 32, height: 32)
        .accessibilityHidden(true)
    }

    @ViewBuilder
    private var modeBadges: some View {
        let labels = state.modeBadgeLabels
        if !labels.isEmpty {
            HStack(spacing: 4) {
                ForEach(labels, id: \.self) { label in
                    Text(label)
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(muted)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 2)
                        .background(Capsule().fill(Color.white.opacity(0.08)))
                }
            }
        }
    }

    private var cancelButton: some View {
        HudGlassIconButton(
            systemName: "xmark",
            accessibilityLabel: "Cancel dictation",
            size: 26,
            reduceTransparency: reduceTransparency
        ) {
            Task { _ = try? await client.cancel() }
        }
    }

    private var noticeBadge: some View {
        Image(systemName: state.snapshot.noticeLevel == "warning" ? "exclamationmark.triangle.fill" : "xmark.octagon.fill")
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(state.snapshot.noticeLevel == "warning" ? Color.orange : Color.red.opacity(0.9))
            .accessibilityLabel("\(state.snapshot.noticeLevel == "warning" ? "Warning" : "Error"): \(state.noticeTitle)")
    }
}

/// Applies Liquid Glass / fallback chrome on external monitors; notch housing stays clear.
private struct ExternalPillGlass<S: InsettableShape>: ViewModifier {
    let hasNotch: Bool
    let reduceTransparency: Bool
    let shape: S

    func body(content: Content) -> some View {
        if hasNotch {
            content
        } else {
            content.hudGlass(in: shape, reduceTransparency: reduceTransparency)
        }
    }
}
