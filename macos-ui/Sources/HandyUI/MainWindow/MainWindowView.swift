import SwiftUI

struct MainWindowView: View {
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

    var snapshot = false
    @Namespace private var sidebarSelection
    @Environment(\.roseMotion) private var motion
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceTransparency) private var opaque
    private var palette: RosePalette { RosePalette(colorScheme: scheme, reduceTransparency: opaque) }

    private var t: L10n { model.appearance.strings }
    private var voiceActivity: Bool {
        model.hud.isRecordingLike
            || model.hud.voiceOrbAnimating
            || (snapshot && model.selectedSection == .voiceMode && model.voice.uiState.active)
    }

    var body: some View {
        HStack(spacing: 0) {
            sidebar
            Rectangle().fill(palette.hairline).frame(width: 1)
            detail
        }
        .background { RoseWindowBackdrop(frosted: !snapshot, activeEnergy: voiceActivity) }
        .ignoresSafeArea(edges: .top)
        .sheet(isPresented: $model.showPermissionsOnboarding) {
            PermissionsOnboardingView(client: client, window: model, model: model.onboarding) {
                model.showPermissionsOnboarding = false
            }
            .interactiveDismissDisabled()
        }
        .background {
            Button(t("Debug")) {
                Task {
                    await model.updateSettings(SettingsPatch(["debug_mode": .bool(!model.debugMode)]), client: client)
                }
            }
            .keyboardShortcut("d", modifiers: [.command, .shift])
            .opacity(0)
            .accessibilityHidden(true)
            .frame(width: 0, height: 0)
            Button(t("Settings")) {
                model.selectedSection = .general
            }
            .keyboardShortcut(",", modifiers: .command)
            .opacity(0)
            .frame(width: 0, height: 0)
            .accessibilityHidden(true)
        }
        .handyAppearance(model.appearance)
        .task(id: model.connected) {
            guard !snapshot, model.connected else { return }
            await model.evaluateOnboardingPresentation(client: client)
        }
    }

    private var sidebar: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    ForEach(SidebarGroup.allCases) { group in
                        VStack(alignment: .leading, spacing: 3) {
                            Text(t(group.rawValue).uppercased())
                                .font(.caption2.weight(.semibold))
                                .tracking(1.2)
                                .foregroundStyle(.secondary)
                                .padding(.leading, 10)
                                .padding(.bottom, 3)
                                .accessibilityAddTraits(.isHeader)
                            ForEach(group.sections(debugMode: model.debugMode)) { section in
                                sidebarButton(section)
                            }
                        }
                    }
                }
                .padding(.horizontal, 10)
                .padding(.top, 38)
                .padding(.bottom, 10)
                .animation(motion.glide, value: model.selectedSection)
            }
            ConnectionStatusFooter(connected: model.connected, modelName: model.selectedModelName,
                                   active: voiceActivity)
        }
        .frame(width: 204)
        .background(palette.sidebarFill)
    }

    private func sidebarButton(_ section: MainWindowSection) -> some View {
        let selected = model.selectedSection == section
        let shape = RoundedRectangle(cornerRadius: 8)
        return Button { model.selectedSection = section } label: {
            HStack(spacing: 8) {
                Image(systemName: section.systemImage)
                    .foregroundStyle(selected ? palette.activeIcon : Color.secondary)
                    .symbolEffect(.bounce.up.byLayer, value: motion.enabled && selected)
                    .frame(width: 16)
                Text(t(section.title))
                    .foregroundStyle(selected ? palette.label : Color.primary)
                    .lineLimit(1)
                Spacer(minLength: 0)
            }
            .font(.system(size: 12, weight: selected ? .semibold : .regular))
            .padding(.horizontal, 9)
            .frame(height: 29)
            .background {
                if selected {
                    shape.fill(palette.activeFill)
                        .overlay(shape.strokeBorder(palette.activeBorder))
                        .shadow(color: palette.activeIcon.opacity(0.10), radius: 4)
                        .matchedGeometryEffect(id: "section", in: sidebarSelection)
                        .transition(.identity)
                } else {
                    HoverFillOverlay(kind: .roundedRect(8), color: NSColor.labelColor.withAlphaComponent(0.07))
                }
            }
            .contentShape(shape)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var detail: some View {
        VStack(spacing: 0) {
            ZStack {
                WindowDragArea()
                HStack {
                    Text(t(model.selectedSection.title))
                        .font(.system(size: 18, weight: .semibold))
                        .contentTransition(motion.enabled ? .interpolate : .identity)
                        .animation(motion.reveal, value: model.selectedSection)
                        .accessibilityAddTraits(.isHeader)
                    Spacer()
                    if model.selectedSection == .voiceMode {
                        VoiceStudioToolbar(model: model.voice)
                    }
                }
                .padding(.horizontal, 16)
            }
            .frame(height: 48)
            Rectangle().fill(palette.hairline).frame(height: 1)
            if let error = model.lastError, !error.isEmpty {
                errorBanner(error)
                Divider()
            }
            ZStack {
                content
                    .id(model.selectedSection)
                    .transition(motion.enabled ? .opacity.combined(with: .offset(y: 4)) : .identity)
            }
            .clipped()
            .animation(motion.reveal, value: model.selectedSection)
        }
        .frame(minWidth: 480, maxWidth: .infinity, maxHeight: .infinity)
        .task(id: model.selectedSection) {
            guard !snapshot else { return }
            await model.refresh(for: model.selectedSection, client: client)
        }
    }

    @ViewBuilder
    private var content: some View {
        switch model.selectedSection {
        case .general:
            GeneralSettingsView(model: model, client: client)
        case .history:
            HistoryView(model: model, client: client)
        case .models:
            ModelsView(model: model, client: client)
        case .postProcessing:
            PostProcessingView(model: model, client: client)
        case .automation:
            AutomationView(model: model, client: client)
        case .voiceMode:
            VoiceModeView(client: client, model: model.voice, snapshot: snapshot)
        case .advanced:
            AdvancedSettingsView(model: model, client: client)
        case .debug:
            DebugSettingsView(model: model, client: client)
        case .about:
            AboutView(model: model, client: client)
        }
    }

    private func errorBanner(_ error: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(RoseGlass.amber)
            Text(t(error))
                .font(.callout)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            Button(t("Dismiss")) {
                model.lastError = nil
            }
            .buttonStyle(.plain)
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoseGlass.amber.opacity(0.10))
    }
}

struct ConnectionStatusFooter: View {
    let connected: Bool
    let modelName: String
    var active = false
    @Environment(\.strings) private var t

    var body: some View {
        VStack(spacing: 0) {
            Divider()
            HStack(spacing: 8) {
                RoseStatusDot(color: connected ? RoseGlass.moss : RoseGlass.amber, active: connected && active)
                VStack(alignment: .leading, spacing: 1) {
                    Text(connected ? "Handy" : t("Handy Offline"))
                        .font(.caption.weight(.semibold))
                    if connected {
                        Text(modelName.isEmpty ? t("No Model Selected") : modelName)
                            .font(.caption2).foregroundStyle(.secondary).lineLimit(1)
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
        }
        .accessibilityElement(children: .combine)
    }
}
