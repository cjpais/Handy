import SwiftUI

/// Native macOS main window shell: Apple HIG `NavigationSplitView` with a
/// Liquid Glass sidebar (`.listStyle(.sidebar)` picks up macOS 26 Liquid Glass
/// automatically; older systems get the standard vibrant sidebar material).
struct MainWindowView: View {
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

    private var t: L10n { model.appearance.strings }

    var body: some View {
        NavigationSplitView {
            sidebar
        } detail: {
            detail
        }
        .navigationTitle(t(model.selectedSection.title))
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
            guard model.connected else { return }
            await model.evaluateOnboardingPresentation(client: client)
        }
    }

    private var sidebar: some View {
        List(selection: sidebarSelection) {
            ForEach(SidebarGroup.allCases) { group in
                Section(t(group.rawValue)) {
                    ForEach(group.sections(debugMode: model.debugMode)) { section in
                        Label(t(section.title), systemImage: section.systemImage)
                            .tag(section)
                    }
                }
            }
        }
        .listStyle(.sidebar)
        .navigationSplitViewColumnWidth(min: 185, ideal: 214, max: 270)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            ConnectionStatusFooter(connected: model.connected, modelName: model.selectedModelName)
        }
    }

    private var sidebarSelection: Binding<MainWindowSection?> {
        Binding(
            get: { model.selectedSection },
            set: { newValue in
                if let newValue {
                    model.selectedSection = newValue
                }
            }
        )
    }

    private var detail: some View {
        VStack(spacing: 0) {
            if let error = model.lastError, !error.isEmpty {
                errorBanner(error)
                Divider()
            }
            content
        }
        .frame(minWidth: 480, maxWidth: .infinity, maxHeight: .infinity)
        .task(id: model.selectedSection) {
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
            VoiceModeView(client: client, model: model.voice)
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
    @Environment(\.strings) private var t

    var body: some View {
        VStack(spacing: 0) {
            Divider()
            HStack(spacing: 8) {
                Circle()
                    .fill(connected ? RoseGlass.moss : RoseGlass.amber)
                    .frame(width: 8, height: 8)
                    .accessibilityHidden(true)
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
        .background(.bar)
        .accessibilityElement(children: .combine)
    }
}
