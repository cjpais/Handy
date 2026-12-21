import AppKit
import SwiftUI

/// Local state for the About section. Kept off SwiftUI `@State` macros so
/// Command Line Tools builds keep working.
@MainActor
@Observable
final class AboutState {
    var version: String?
    var lastError: String?
    var quitting = false

    func refresh(client: ControlApiClient) async {
        do {
            version = try await client.getStatus().version
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func quit(client: ControlApiClient, connected: Bool) async {
        guard !quitting else { return }
        quitting = true
        defer { quitting = false }
        do {
            _ = try await client.quit()
            lastError = nil
        } catch {
            if connected {
                lastError = MainWindowModel.errorMessage(error)
            } else {
                NSApp.terminate(nil)
            }
        }
    }
}

struct AboutView: View {
    @Environment(\.strings) private var t
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    @Bindable var state: AboutState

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

                runtimeCard

                if let error = state.lastError, !error.isEmpty {
                    Text(t(error))
                        .font(.caption)
                        .foregroundStyle(RoseGlass.amber)
                        .multilineTextAlignment(.center)
                        .frame(maxWidth: 380)
                        .fixedSize(horizontal: false, vertical: true)
                }

                Button(role: .destructive) {
                    Task { await state.quit(client: client, connected: model.connected) }
                } label: {
                    Text(state.quitting ? t("Quitting…") : t("Quit Handy"))
                        .frame(minWidth: 120)
                }
                .controlSize(.large)
                .disabled(state.quitting)
            }
            .padding(.horizontal, 32)
            .padding(.vertical, 36)
            .frame(maxWidth: .infinity)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task {
            await state.refresh(client: client)
        }
    }

    private var appIcon: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .fill(
                    LinearGradient(
                        colors: [
                            RoseGlass.deepRose.opacity(0.95),
                            RoseGlass.deepRose.opacity(0.65),
                        ],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                )
                .frame(width: 96, height: 96)
                .shadow(color: Color.black.opacity(0.16), radius: 12, x: 0, y: 6)
            Image(systemName: "waveform")
                .font(.system(size: 40, weight: .semibold))
                .foregroundStyle(.white)
                .accessibilityHidden(true)
        }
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
        .background(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(Color.primary.opacity(0.045))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(Color.primary.opacity(0.08))
        )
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
