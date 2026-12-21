import AppKit
import SwiftUI

struct MenuBarView: View {
    @Bindable var hud: HudState
    @Bindable var menu: MenuBarModel
    let client: ControlApiClient
    var onOpenWindow: (@MainActor (String) -> Void)? = nil
    var snapshotDate: Date? = nil
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.colorScheme) private var scheme
    @Environment(\.roseMotion) private var motion

    private var t: L10n { menu.appearance.strings }
    private var palette: RosePalette { RosePalette(colorScheme: scheme, reduceTransparency: reduceTransparency) }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 7) {
                RoseStatusDot(color: hud.connected ? RoseGlass.moss : RoseGlass.amber,
                              active: false, size: 7, glow: hud.connected)
                Text("Handy").font(.headline)
                    .accessibilityValue(hud.connected ? t("Connected") : t("Offline"))
                if let phase = hud.menuPhaseLabel, phase != t("Recording") {
                    Text(phase).font(.caption).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                if let profile = hud.snapshot.profile ?? menu.activeProfileName, !profile.isEmpty {
                    RosePillChip(text: t("Profile") + ": " + profile)
                }
            }
            if let error = menu.lastError ?? menu.refreshError ?? menu.historyError {
                HStack {
                    Text(t(error)).font(.caption).lineLimit(3).help(t(error))
                    Spacer(minLength: 0)
                    if menu.lastError != nil {
                        Button(t("Dismiss")) { menu.lastError = nil }
                    } else {
                        Button(t("Retry")) { Task { await menu.refresh(client: client) } }
                            .disabled(menu.refreshing)
                    }
                }
                .buttonStyle(MenuBarHoverButtonStyle())
                .foregroundStyle(RoseGlass.amber)
            }
            HStack(spacing: 8) {
                tile(voice: false)
                tile(voice: true)
            }
            .disabled(!hud.connected || menu.pending != nil)
            MenuBarControls(menu: menu, client: client)
            MenuBarRecents(menu: menu, client: client, snapshotDate: snapshotDate)
            Rectangle().fill(palette.hairline).frame(height: 1)
            HStack(spacing: 4) {
                Button(t("Voice Canvas") + " ⌘1") { openWindow(target: "voice-canvas") }
                    .keyboardShortcut("1", modifiers: .command)
                    .accessibilityLabel(t("Voice Canvas"))
                Spacer(minLength: 0)
                Button { openWindow(target: "settings") } label: {
                    Text(t("Settings") + " ⌘,")
                }
                .accessibilityLabel(t("Settings"))
                .keyboardShortcut(",", modifiers: .command)
                .help(t("Settings") + "  ⌘,")
                Spacer(minLength: 0)
                Button { Task { await quitHandy() } } label: {
                    Text(t("Quit") + " ⌘Q").foregroundStyle(.secondary)
                }
                .keyboardShortcut("q", modifiers: .command)
                .accessibilityLabel(t("Quit Handy"))
                .help(t("Quit Handy") + "  ⌘Q")
            }
            .buttonStyle(MenuBarHoverButtonStyle())
            .lineLimit(1)
            .minimumScaleFactor(0.82)
        }
        .padding(11)
        .frame(width: 300)
        .background {
            MenuBackdrop(hud: hud)
                .opacity(snapshotDate == nil && !reduceTransparency ? 0.86 : 1)
        }
        .handyAppearance(menu.appearance)
        .environment(\.roseSuspended, snapshotDate == nil && !menu.visible)
        .onAppear { menu.visible = true }
        .onDisappear { menu.visible = false }
        .task {
            guard snapshotDate == nil else { return }
            await menu.refreshIfStale(client: client)
        }
    }

    private func tile(voice: Bool) -> some View {
        let active = voice ? hud.snapshot.voiceActive : hud.statusIsRecording
        let color = voice ? RoseGlass.cyan : RoseGlass.rose
        let tint = RosePalette.color(voice ? 0x69C9FF : 0xF28CBB)
        let endTint = RosePalette.color(voice ? 0x587DF0 : 0xDA5893)
        let startOpacity = voice ? (active ? 0.20 : 0.11) : (active ? 0.26 : 0.14)
        let endOpacity = voice ? (active ? 0.12 : 0.06) : (active ? 0.13 : 0.07)
        let borderOpacity = voice ? (active ? 0.32 : 0.20) : (active ? 0.36 : 0.22)
        let shape = RoundedRectangle(cornerRadius: 10)
        let key = voice ? "voice_mode" : menu.dictationBinding
        let title = voice ? t("Voice Tile") : t(active ? "Dictating" : "Dictate")
        return Button {
            Task {
                await menu.perform(voice ? .voice : .dictate) {
                    if voice {
                        if active { _ = try await client.stopConversation() }
                        else { _ = try await client.startConversation() }
                    } else {
                        _ = try await client.toggleDictation(binding: key)
                    }
                }
            }
        } label: {
            VStack(alignment: .leading, spacing: 5) {
                HStack {
                    if menu.pending == (voice ? .voice : .dictate) {
                        ProgressView().controlSize(.small)
                    } else {
                        tileSymbol(voice: voice, active: active)
                            .font(.system(size: 17, weight: .semibold)).foregroundStyle(color)
                            .accessibilityHidden(true)
                    }
                    Spacer(minLength: 2)
                    KeycapBadge(binding: menu.settings?.bindings?[key]?.currentBinding ?? "")
                }
                Text(title).font(.subheadline.weight(.semibold)).lineLimit(1).minimumScaleFactor(0.8)
                Group {
                    if !voice, let start = hud.recordingStart {
                        HStack(spacing: 3) {
                            RecordingElapsed(start: start, referenceDate: snapshotDate)
                            Text("· " + t("Stop"))
                        }
                    } else {
                        Text(voice ? "Hermes · " + t.mode(menu.settings?.voiceHermesMode ?? "hybrid") :
                             LanguageCatalog.displayName(for: menu.settings?.selectedLanguage ?? "auto", language: t.language))
                    }
                }
                .font(.caption.monospacedDigit()).foregroundStyle(.secondary).lineLimit(1).minimumScaleFactor(0.8)
            }
            .padding(9)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background {
                if reduceTransparency { shape.fill(palette.cardFill) }
                shape.fill(.linearGradient(colors: [tint.opacity(startOpacity), endTint.opacity(endOpacity)],
                                           startPoint: .topLeading, endPoint: .bottomTrailing))
                shape.strokeBorder(tint.opacity(borderOpacity))
            }
            .modifier(RoseHoverCard(tint: color, cornerRadius: 10))
            .contentShape(shape)
        }
        .buttonStyle(RoseCardButtonStyle())
        .accessibilityHint(active ? t("Stop") : title)
        .help(active ? t("Stop") + " · " + title : title)
    }

    @ViewBuilder
    private func tileSymbol(voice: Bool, active: Bool) -> some View {
        if voice {
            MenuVoiceSymbol(hud: hud)
        } else {
            Image(systemName: active ? "stop.circle.fill" : "mic")
                .contentTransition(motion.enabled ? .symbolEffect(.replace.downUp) : .identity)
                .symbolEffect(.breathe.pulse, isActive: active && motion.enabled)
                .animation(motion.snappy, value: active)
        }
    }

    private func openWindow(target: String) {
        if let onOpenWindow {
            onOpenWindow(target)
        } else {
            Task {
                do { _ = try await client.openWindow(target: target) }
                catch { menu.lastError = MainWindowModel.errorMessage(error) }
            }
        }
    }

    private func quitHandy() async {
        do {
            _ = try await client.quit()
            menu.lastError = nil
        } catch {
            if hud.connected {
                menu.lastError = MainWindowModel.errorMessage(error)
            } else {
                NSApp.terminate(nil)
            }
        }
    }
}

private struct MenuVoiceSymbol: View {
    let hud: HudState
    @Environment(\.roseMotion) private var motion

    var body: some View {
        Image(systemName: "waveform.circle")
            .symbolEffect(.variableColor.iterative, isActive: motion.enabled && hud.voiceOrbAnimating)
    }
}

private struct MenuBackdrop: View {
    let hud: HudState
    @Environment(\.roseSuspended) private var suspended

    var body: some View {
        RoseWindowBackdrop(frosted: false, activeEnergy: !suspended && (hud.statusIsRecording || hud.voiceOrbAnimating))
    }
}

extension HudState {
    var statusIsRecording: Bool {
        isRecordingLike || snapshot.phase == "recording"
    }
}
