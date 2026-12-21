import SwiftUI

/// Local state for the permissions sheet. Avoids SwiftUI `@State` macros so
/// Command Line Tools builds keep working.
@MainActor
@Observable
final class PermissionsOnboardingModel {
    var status: PermissionsStatus?
    var lastError: String?
    var busy = false
    var finishing = false

    func refresh(client: ControlApiClient) async {
        do {
            status = try await client.getPermissions()
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func grant(kind: String, client: ControlApiClient) async {
        busy = true
        defer { busy = false }
        do {
            status = try await client.requestPermission(kind: kind)
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
        await refresh(client: client)
    }

    func openSettings(kind: String, client: ControlApiClient) async {
        busy = true
        defer { busy = false }
        do {
            _ = try await client.openPermissionSettings(kind: kind)
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func finish(client: ControlApiClient) async -> Bool {
        finishing = true
        defer { finishing = false }
        await refresh(client: client)
        guard let status else {
            lastError = "Could not read permission status."
            return false
        }
        if !status.microphoneAuthorized {
            lastError = "Microphone access is still \(status.microphone.replacingOccurrences(of: "_", with: " "))."
            return false
        }
        if !status.accessibility {
            lastError = "Accessibility access is still required for shortcuts and paste."
            return false
        }
        do {
            _ = try await client.completeOnboarding()
            lastError = nil
            return true
        } catch {
            lastError = MainWindowModel.errorMessage(error)
            return false
        }
    }
}

/// Apple HIG permissions onboarding: live Microphone and Accessibility status,
/// Grant / Open System Settings / Recheck, then Continue to finish setup.
struct PermissionsOnboardingView: View {
    let client: ControlApiClient
    var onComplete: () -> Void
    @Bindable var model: PermissionsOnboardingModel

    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    init(
        client: ControlApiClient,
        onComplete: @escaping () -> Void,
        model: PermissionsOnboardingModel = PermissionsOnboardingModel()
    ) {
        self.client = client
        self.onComplete = onComplete
        self.model = model
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            header
            permissionCard(
                title: "Microphone",
                systemImage: "mic.fill",
                statusText: microphoneStatusText,
                granted: model.status?.microphoneAuthorized == true,
                kind: "microphone"
            )
            permissionCard(
                title: "Accessibility",
                systemImage: "accessibility",
                statusText: accessibilityStatusText,
                granted: model.status?.accessibility == true,
                kind: "accessibility"
            )
            if let error = model.lastError, !error.isEmpty {
                Text(error)
                    .font(.callout)
                    .foregroundStyle(.orange)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Button("Recheck") {
                    Task { await model.refresh(client: client) }
                }
                .disabled(model.busy || model.finishing)
                Spacer()
                Button(model.finishing ? "Finishing…" : continueTitle) {
                    Task {
                        if await model.finish(client: client) {
                            onComplete()
                        }
                    }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(model.busy || model.finishing)
            }
        }
        .padding(24)
        .frame(minWidth: 440, idealWidth: 480)
        .menuBarGlass(reduceTransparency: reduceTransparency)
        .task {
            await model.refresh(client: client)
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("Finish Setup")
                .font(.title2.weight(.semibold))
            Text("Handy needs Microphone access to hear you and Accessibility access to paste dictation and run global shortcuts.")
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var microphoneStatusText: String {
        switch model.status?.microphone {
        case "authorized": return "Authorized"
        case "denied": return "Denied"
        case "restricted": return "Restricted"
        case "not_determined": return "Not Determined"
        case let value? where !value.isEmpty:
            return value.replacingOccurrences(of: "_", with: " ").capitalized
        default:
            return "Checking…"
        }
    }

    private var accessibilityStatusText: String {
        guard let status = model.status else { return "Checking…" }
        return status.accessibility ? "Granted" : "Required"
    }

    private var continueTitle: String {
        model.status?.onboardingCompleted == true ? "Continue" : "Finish Setup"
    }

    private func permissionCard(
        title: String,
        systemImage: String,
        statusText: String,
        granted: Bool,
        kind: String
    ) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                Image(systemName: systemImage)
                    .font(.title3)
                    .foregroundStyle(granted ? Color.green : Color.orange)
                    .frame(width: 28)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.headline)
                    Text(statusText)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                Image(systemName: granted ? "checkmark.circle.fill" : "exclamationmark.circle")
                    .foregroundStyle(granted ? Color.green : Color.orange)
            }
            HStack(spacing: 8) {
                Button("Grant") {
                    Task { await model.grant(kind: kind, client: client) }
                }
                .disabled(granted || model.busy)
                Button("Open System Settings") {
                    Task { await model.openSettings(kind: kind, client: client) }
                }
                .disabled(model.busy)
                Button("Recheck") {
                    Task { await model.refresh(client: client) }
                }
                .disabled(model.busy)
            }
            .controlSize(.small)
        }
        .padding(14)
        .background(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(Color.primary.opacity(0.05))
        )
    }
}
