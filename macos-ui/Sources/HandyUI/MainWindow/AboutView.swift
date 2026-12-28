import AppKit
import SwiftUI
#if HANDY_UPDATES
import Combine
import Sparkle
#endif

/// Local state for the About section. Kept off SwiftUI `@State` macros so
/// Command Line Tools builds keep working.
@MainActor
@Observable
final class AboutState {
    var version: String?
    var lastError: String?
    #if HANDY_UPDATES
    private(set) var updateController: SPUStandardUpdaterController?
    #endif

    func startUpdater() {
        #if HANDY_UPDATES
        guard updateController == nil,
              Bundle.main.object(forInfoDictionaryKey: "SUPublicEDKey") != nil else { return }
        updateController = SPUStandardUpdaterController(
            startingUpdater: true, updaterDelegate: nil, userDriverDelegate: nil
        )
        #endif
    }

    func refresh(client: ControlApiClient) async {
        do {
            version = try await client.getStatus().version
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }
}

struct AboutView: View {
    @Environment(\.strings) private var t
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    @Bindable var state: AboutState
    @ViewState private var canCheck = false
    @ViewState private var automaticChecks = false

    init(
        model: MainWindowModel,
        client: ControlApiClient,
        state: AboutState = AboutState()
    ) {
        self.model = model
        self.client = client
        self.state = state
    }

    var body: some View {
        ScrollView {
            VStack(spacing: 18) {
                appIcon
                VStack(spacing: 4) {
                    Text("Handy")
                        .font(.system(size: 32, weight: .bold, design: .rounded))
                    Text(t("Version") + " \(displayVersion)")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                }
                Text(t("Speech to text, post-processing, and automation — running natively on macOS."))
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: 380)
                    .fixedSize(horizontal: false, vertical: true)

                updateControls
                runtimeCard

                if let error = state.lastError, !error.isEmpty {
                    Text(t(error))
                        .font(.caption)
                        .foregroundStyle(RoseGlass.amber)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 380)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .padding(.horizontal, 32)
            .padding(.vertical, 36)
            .frame(maxWidth: .infinity)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task {
            if state.version == nil { await state.refresh(client: client) }
        }
    }

    private var updateControls: some View {
        VStack(spacing: 12) {
            HStack(spacing: 16) {
                #if HANDY_UPDATES
                if let controller = state.updateController {
                    Button(t("Update")) { controller.checkForUpdates(nil) }
                        .buttonStyle(.borderedProminent)
                        .disabled(!canCheck || model.navigationLocked)
                        .onReceive(controller.updater.publisher(for: \.canCheckForUpdates)) {
                            canCheck = $0
                        }
                }
                #endif
                if let url = URL(string: "https://github.com/dadg-tech/Handy/releases/latest") {
                    Link(t("Release notes"), destination: url)
                }
            }
            #if HANDY_UPDATES
            if let updater = state.updateController?.updater {
                Toggle(t("Automatically check for updates"), isOn: $automaticChecks)
                    .onReceive(updater.publisher(for: \.automaticallyChecksForUpdates)) {
                        automaticChecks = $0
                    }
                    .onChange(of: automaticChecks) { _, enabled in
                        if updater.automaticallyChecksForUpdates != enabled {
                            updater.automaticallyChecksForUpdates = enabled
                        }
                    }
            }
            #endif
        }
    }

    private var appIcon: some View {
        Image(nsImage: NSApp.applicationIconImage)
            .resizable()
            .scaledToFit()
            .frame(width: 112, height: 112)
            .accessibilityLabel(t("Handy app icon"))
    }

    private var runtimeCard: some View {
        VStack(spacing: 0) {
            infoRow(
                title: t("Runtime Architecture"),
                value: t("Pure Rust Core + Native SwiftUI Liquid Glass"),
                systemImage: "cpu"
            )
            Divider()
                .padding(.leading, 34)
            infoRow(
                title: t("Interface"),
                value: t("Native macOS SwiftUI"),
                systemImage: "macwindow"
            )
            Divider()
                .padding(.leading, 34)
            infoRow(
                title: t("Handy Core"),
                value: model.connected ? t("Connected") : t("Offline"),
                systemImage: model.connected ? "checkmark.circle.fill" : "circle.dashed"
            )
        }
        .padding(.vertical, 4)
        .frame(maxWidth: 440)
        .modifier(RoseGlassCard())
    }

    private func infoRow(title: String, value: String, systemImage: String) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: systemImage)
                .font(.callout)
                .foregroundStyle(.secondary)
                .frame(width: 20)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Text(value)
                    .font(.callout.weight(.medium))
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 10)
    }

    private var displayVersion: String {
        guard let version = state.version, !version.isEmpty else { return "—" }
        return version
    }
}
