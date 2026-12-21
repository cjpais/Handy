import SwiftUI

/// Dark translucent capsule / notch HUD matching Handy's overlay language:
/// pink accent waveform, live partial + translation, phase chrome, voice controls.
struct NotchHudView: View {
    @Bindable var state: HudState
    let client: ControlApiClient
    @Bindable var chrome: NotchChrome

    private let accent = Color(red: 0.949, green: 0.549, blue: 0.733)
    private let surface = Color.black.opacity(0.82)
    private let hairline = Color.white.opacity(0.10)
    private let muted = Color.white.opacity(0.62)
    private let faint = Color.white.opacity(0.40)

    var body: some View {
        Group {
            if state.waveformAnimating {
                TimelineView(.animation(minimumInterval: 1 / 90, paused: false)) { timeline in
                    hud
                        .onChange(of: timeline.date) { _, date in
                            state.tickWaveform(now: date.timeIntervalSinceReferenceDate)
                        }
                        .onAppear {
                            state.tickWaveform(now: timeline.date.timeIntervalSinceReferenceDate)
                        }
                }
            } else {
                hud
            }
        }
    }

    @ViewBuilder
    private var hud: some View {
        Group {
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
            case .live:
                livePanel
            case .recording:
                recordingPill
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: chrome.hasNotch ? .bottom : .center)
        .padding(.top, chrome.hasNotch ? chrome.notchInset : 0)
    }

    private var recordingPill: some View {
        HStack(spacing: 8) {
            Circle()
                .fill(accent)
                .frame(width: 7, height: 7)
                .shadow(color: accent.opacity(0.55), radius: 4)
            waveform
            cancelButton
        }
        .padding(.horizontal, 12)
        .frame(height: 40)
        .background(capsuleBackground(radius: 20))
    }

    private var workingPill: some View {
        HStack(spacing: 8) {
            ProgressView()
                .controlSize(.small)
                .tint(accent)
            Text(state.workingLabel)
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(muted)
            Spacer(minLength: 0)
            cancelButton
        }
        .padding(.horizontal, 12)
        .frame(height: 40)
        .background(capsuleBackground(radius: 18))
    }

    private var livePanel: some View {
        VStack(alignment: .leading, spacing: 0) {
            previewBlock
            Divider().overlay(hairline)
            HStack(spacing: 8) {
                if state.isWorking {
                    ProgressView()
                        .controlSize(.small)
                        .tint(accent)
                    Text(state.workingLabel)
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(muted)
                } else {
                    Circle()
                        .fill(accent)
                        .frame(width: 7, height: 7)
                    waveform
                }
                Spacer(minLength: 0)
                if state.noticeVisible {
                    noticeBadge
                }
                cancelButton
            }
            .padding(.horizontal, 12)
            .frame(height: 40)
        }
        .background(capsuleBackground(radius: 16))
    }

    private var previewBlock: some View {
        VStack(alignment: .leading, spacing: 4) {
            if !state.previewText.isEmpty {
                Text(state.previewText)
                    .font(.system(size: 15).italic())
                    .foregroundStyle(.white)
                    .lineLimit(3)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if !state.translatedText.isEmpty {
                Text(state.translatedText)
                    .font(.system(size: 13))
                    .foregroundStyle(muted)
                    .lineLimit(2)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            if state.noticeVisible, let detail = state.snapshot.noticeDetail, !detail.isEmpty {
                Text(detail)
                    .font(.system(size: 12))
                    .foregroundStyle(muted)
                    .lineLimit(2)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private var noticePill: some View {
        HStack(spacing: 7) {
            noticeBadge
            Text(noticeTitle)
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(.white)
                .lineLimit(1)
        }
        .padding(.horizontal, 13)
        .frame(height: 40)
        .background(capsuleBackground(radius: 20))
    }

    private var securePill: some View {
        HStack(spacing: 8) {
            Image(systemName: "lock.fill")
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(Color.orange)
            Text("Secure Input")
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(.white)
        }
        .padding(.horizontal, 14)
        .frame(height: 40)
        .background(capsuleBackground(radius: 20))
    }

    private var voicePill: some View {
        HStack(spacing: 10) {
            Circle()
                .fill(voiceOrb)
                .frame(width: 28, height: 28)
                .overlay {
                    Circle().stroke(Color.white.opacity(0.18), lineWidth: 1)
                }
            VStack(alignment: .leading, spacing: 1) {
                Text(state.voiceStatusLabel)
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(.white)
                Text(state.snapshot.voiceMode.replacingOccurrences(of: "_", with: " "))
                    .font(.system(size: 10))
                    .foregroundStyle(muted)
                    .lineLimit(1)
            }
            Spacer(minLength: 0)
            if state.snapshot.hermesPendingCount > 0 {
                Button {
                    Task { try? await client.openWindow(target: "voice-canvas") }
                } label: {
                    Text("\(state.snapshot.hermesPendingCount)")
                        .font(.system(size: 10, weight: .bold))
                        .foregroundStyle(.black)
                        .padding(.horizontal, 6)
                        .padding(.vertical, 3)
                        .background(Capsule().fill(Color.orange))
                }
                .buttonStyle(.plain)
                .help(state.snapshot.hermesSummary ?? "Hermes approval pending")
            }
            Button {
                Task {
                    if state.snapshot.voicePaused {
                        _ = try? await client.resumeConversation()
                    } else {
                        _ = try? await client.pauseConversation()
                    }
                }
            } label: {
                Image(systemName: state.snapshot.voicePaused ? "play.fill" : "pause.fill")
                    .font(.system(size: 10, weight: .bold))
                    .foregroundStyle(muted)
                    .frame(width: 26, height: 26)
                    .background(Circle().fill(Color.white.opacity(0.08)))
            }
            .buttonStyle(.plain)
            Button {
                Task { _ = try? await client.stopConversation() }
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .bold))
                    .foregroundStyle(muted)
                    .frame(width: 26, height: 26)
                    .background(Circle().fill(Color.white.opacity(0.08)))
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 10)
        .frame(height: 48)
        .background(capsuleBackground(radius: 24))
    }

    private var waveform: some View {
        HStack(alignment: .center, spacing: 3) {
            ForEach(0..<HudState.barCount, id: \.self) { index in
                let value = index < state.waveformBars.count ? state.waveformBars[index] : 0
                Capsule()
                    .fill(accent)
                    .frame(width: 4, height: max(3, min(18, 3 + CGFloat(value) * 15)))
            }
        }
        .frame(height: 18)
        .animation(.linear(duration: 0.08), value: state.waveformBars)
    }

    private var cancelButton: some View {
        Button {
            Task { _ = try? await client.cancel() }
        } label: {
            Image(systemName: "xmark")
                .font(.system(size: 8, weight: .bold))
                .foregroundStyle(muted)
                .frame(width: 22, height: 22)
                .background(Circle().fill(Color.white.opacity(0.08)))
        }
        .buttonStyle(.plain)
    }

    private var noticeBadge: some View {
        Image(systemName: state.snapshot.noticeLevel == "warning" ? "exclamationmark.triangle.fill" : "xmark.octagon.fill")
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(state.snapshot.noticeLevel == "warning" ? Color.orange : Color.red.opacity(0.9))
    }

    private var noticeTitle: String {
        if let code = state.snapshot.noticeCode, !code.isEmpty {
            return code.replacingOccurrences(
                of: "([a-z])([A-Z])",
                with: "$1 $2",
                options: .regularExpression
            )
        }
        return state.snapshot.noticeDetail ?? "Notice"
    }

    private var voiceOrb: RadialGradient {
        if state.snapshot.voicePaused {
            return RadialGradient(
                colors: [Color.gray.opacity(0.9), Color.gray.opacity(0.4)],
                center: .center,
                startRadius: 1,
                endRadius: 16
            )
        }
        if state.snapshot.voiceSpeaking || state.snapshot.ttsSpeaking {
            return RadialGradient(
                colors: [Color(red: 1, green: 0.89, blue: 0.95), accent, Color.purple],
                center: .topLeading,
                startRadius: 1,
                endRadius: 18
            )
        }
        return RadialGradient(
            colors: [Color(red: 0.88, green: 0.97, blue: 1), Color(red: 0.41, green: 0.79, blue: 1), Color.blue],
            center: .topLeading,
            startRadius: 1,
            endRadius: 18
        )
    }

    private func capsuleBackground(radius: CGFloat) -> some View {
        RoundedRectangle(cornerRadius: chrome.hasNotch ? max(12, radius - 4) : radius, style: .continuous)
            .fill(surface)
            .overlay {
                RoundedRectangle(cornerRadius: chrome.hasNotch ? max(12, radius - 4) : radius, style: .continuous)
                    .stroke(hairline, lineWidth: 1)
            }
    }
}
