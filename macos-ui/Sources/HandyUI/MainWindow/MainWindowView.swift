import SwiftUI

struct MainWindowView: View {
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

    var snapshot = false
    var snapshotAdvancedState: AdvancedState?
    @Namespace private var sidebarSelection
    @FocusState private var focusedSection: MainWindowSection?
    @Environment(\.roseMotion) private var motion
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceTransparency) private var opaque
    private var palette: RosePalette { RosePalette(colorScheme: scheme, reduceTransparency: opaque) }

    private var t: L10n { model.appearance.strings }
    private var voiceActivity: Bool {
        model.hud.isRecordingLike
            || model.hud.snapshot.voiceSpeaking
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
        .environment(\.roseSuspended, !snapshot && !model.windowVisible)
        .task(id: model.connected && model.windowVisible) {
            guard !snapshot, model.connected, model.windowVisible, model.selectedSection != .models else { return }
            await model.refreshModels(client: client)
        }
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
                                .tracking(model.appearance.appLanguage == .ru ? 0.6 : 1.0)
                                .lineLimit(1)
                                .minimumScaleFactor(0.85)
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
            ConnectionStatusFooter(model: model, client: client,
                                   active: model.hud.isRecordingLike || model.hud.snapshot.voiceSpeaking)
        }
        .frame(width: 168)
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
                    .minimumScaleFactor(0.85)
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
        .focused($focusedSection, equals: section)
        .overlay {
            if focusedSection == section {
                RoundedRectangle(cornerRadius: 8).strokeBorder(palette.activeIcon, lineWidth: 2)
                    .allowsHitTesting(false)
            }
        }
        .help(t(section.title))
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var detail: some View {
        VStack(spacing: 0) {
            ZStack {
                WindowDragArea()
                HStack(spacing: 8) {
                    Text(t(model.selectedSection.title))
                        .font(.system(size: 15, weight: .semibold))
                        .lineLimit(1)
                        .minimumScaleFactor(0.85)
                        .contentTransition(motion.enabled ? .interpolate : .identity)
                        .animation(motion.reveal, value: model.selectedSection)
                        .accessibilityAddTraits(.isHeader)
                    if model.selectedSection == .voiceMode {
                        VoiceStudioToolbar(model: model.voice, client: client, connected: model.connected)
                    } else {
                        Spacer()
                    }
                }
                .padding(.horizontal, 16)
            }
            .frame(height: 42)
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
        .task(id: model.visibleSection) {
            guard !snapshot, let section = model.visibleSection else { return }
            await model.refresh(for: section, client: client)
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
            VoiceModeView(client: client, model: model.voice, hud: model.hud,
                          visible: model.visibleSection == .voiceMode, snapshot: snapshot)
        case .advanced:
            AdvancedSettingsView(model: model, client: client, state: snapshotAdvancedState ?? AdvancedState())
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
            if model.settings == nil || model.selectedSection == .general {
                Button(t("Retry")) {
                    Task {
                        await model.refreshSettings(client: client)
                        if model.selectedSection == .general { await model.refreshAudioDevices(client: client) }
                    }
                }
                .buttonStyle(RosePillButtonStyle())
            }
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
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    var active = false
    @Environment(\.strings) private var t
    @Environment(\.roseSnapshot) private var snapshot

    private var statusText: String {
        guard model.connected else { return t("Handy Offline") }
        let name = model.selectedModelName
        return name.isEmpty ? t("No Model Selected") : name
    }

    var body: some View {
        VStack(spacing: 0) {
            Divider()
            Menu {
                let downloaded = model.models.filter(\.isDownloaded)
                if downloaded.isEmpty {
                    Button(t("No Downloaded Models")) {}
                        .disabled(true)
                }
                ForEach(downloaded) { entry in
                    Button {
                        Task { await model.selectModel(entry, client: client) }
                    } label: {
                        if entry.id == model.selectedModelId {
                            Label(entry.name, systemImage: "checkmark")
                        } else {
                            Text(entry.name)
                        }
                    }
                    .disabled(model.isUnloadingModel)
                }
                Divider()
                if model.modelLoadStatus?.isLoaded == true {
                    Button(t("Unload Model")) {
                        Task { await model.unloadModel(client: client) }
                    }
                    .disabled(model.isUnloadingModel)
                }
                Button(t("Manage Models…")) {
                    model.selectedSection = .models
                }
            } label: {
                let shape = RoundedRectangle(cornerRadius: 7)
                HStack(spacing: 8) {
                    RoseStatusDot(color: model.connected ? RoseGlass.moss : RoseGlass.amber,
                                  active: model.connected && active, size: 7, glow: true)
                    Text(statusText)
                        .font(.caption)
                        .lineLimit(1)
                    Spacer(minLength: 0)
                    Image(systemName: "chevron.up.chevron.down")
                        .font(.caption2)
                        .accessibilityHidden(true)
                }
                .foregroundStyle(.secondary)
                .padding(.horizontal, 8)
                .padding(.vertical, 6)
                .background {
                    shape.fill(.primary.opacity(0.04))
                    shape.strokeBorder(.primary.opacity(0.08))
                    if model.connected && !snapshot {
                        HoverFillOverlay(kind: .roundedRect(7), color: NSColor.labelColor.withAlphaComponent(0.08))
                            .accessibilityHidden(true)
                    }
                }
                .contentShape(shape)
            }
            .menuStyle(.button)
            .buttonStyle(.plain)
            .menuIndicator(.hidden)
            .labelStyle(.titleAndIcon)
            .accessibilityLabel(t("Select Model"))
            .accessibilityValue(statusText)
            .disabled(!model.connected)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
        }
    }
}
