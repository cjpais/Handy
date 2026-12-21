import AppKit
import Foundation
import Observation
import SwiftUI

/// Local state for the Debug section. Kept off SwiftUI `@State` macros so
/// Command Line Tools builds keep working.
@MainActor
@Observable
final class DebugState {
    var logs: [String] = []
    var logError: String?
    var notices: [ActiveNotice] = []
    var lastError: String?
    var loadingLogs = false
    var copiedLogs = false
    var openedFolder: OpenFolderKind?

    private var copyResetTask: Task<Void, Never>?

    func refresh(client: ControlApiClient) async {
        await loadLogs(client: client)
        await loadNotices(client: client)
    }

    func loadLogs(client: ControlApiClient) async {
        loadingLogs = true
        defer { loadingLogs = false }
        do {
            logs = try await client.getLogTail(lines: 200).lines
            logError = nil
        } catch {
            logError = MainWindowModel.errorMessage(error)
        }
    }

    func loadNotices(client: ControlApiClient) async {
        do {
            notices = try await client.getStatusSnapshot().activeNotices
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func openFolder(_ kind: OpenFolderKind, client: ControlApiClient) async {
        do {
            _ = try await client.openFolder(kind: kind)
            openedFolder = kind
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func dismiss(_ notice: ActiveNotice, client: ControlApiClient) async {
        do {
            _ = try await client.dismissNotices(source: notice.source, code: notice.code)
            notices = try await client.getStatusSnapshot().activeNotices
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func dismissAll(client: ControlApiClient) async {
        do {
            _ = try await client.dismissNotices()
            notices = try await client.getStatusSnapshot().activeNotices
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func copyLogs() {
        NSPasteboard.general.clearContents()
        _ = NSPasteboard.general.setString(logs.joined(separator: "\n"), forType: .string)
        copiedLogs = true
        copyResetTask?.cancel()
        copyResetTask = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 1_200_000_000)
            guard !Task.isCancelled else { return }
            self?.copiedLogs = false
        }
    }
}

struct DebugSettingsView: View {
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    @Bindable var state: DebugState

    init(
        model: MainWindowModel,
        client: ControlApiClient,
        state: DebugState = DebugState()
    ) {
        self.model = model
        self.client = client
        self.state = state
    }

    var body: some View {
        VStack(spacing: 0) {
            if let error = state.lastError, !error.isEmpty {
                errorBanner(error)
                Divider()
            }
            Form {
                foldersSection
                logTailSection
                noticesSection
            }
            .formStyle(.grouped)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task {
            await state.refresh(client: client)
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 2_000_000_000)
                if Task.isCancelled { break }
                await state.loadLogs(client: client)
                await state.loadNotices(client: client)
            }
        }
    }

    // MARK: - Folders

    private var foldersSection: some View {
        Section {
            HStack(spacing: 8) {
                ForEach(OpenFolderKind.allCases) { kind in
                    Button {
                        Task { await state.openFolder(kind, client: client) }
                    } label: {
                        Label(kind.title, systemImage: kind.systemImage)
                    }
                    .controlSize(.regular)
                }
                Spacer(minLength: 8)
                if let opened = state.openedFolder {
                    Text("Opened \(opened.title)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        } header: {
            Text("Folders")
        } footer: {
            Text("Opens the selected Handy folder in Finder.")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    // MARK: - Live Log Tail

    private var logTailSection: some View {
        Section {
            HStack(spacing: 8) {
                HStack(spacing: 6) {
                    Circle()
                        .fill(Color.green)
                        .frame(width: 7, height: 7)
                        .accessibilityHidden(true)
                    Text("Last \(state.logs.count) lines")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 8)
                Button("Refresh") {
                    Task { await state.loadLogs(client: client) }
                }
                .controlSize(.small)
                .disabled(state.loadingLogs)
                Button(state.copiedLogs ? "Copied" : "Copy") {
                    state.copyLogs()
                }
                .controlSize(.small)
                .disabled(state.logs.isEmpty)
            }

            ScrollView {
                if state.logs.isEmpty {
                    Text(state.logError ?? "No log lines available.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(8)
                } else {
                    Text(state.logs.joined(separator: "\n"))
                        .font(.system(size: 11, weight: .regular, design: .monospaced))
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(8)
                }
            }
            .frame(minHeight: 220, maxHeight: 300)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(Color.primary.opacity(0.04))
            )
        } header: {
            Text("Live Log Tail")
        } footer: {
            if let logError = state.logError, !logError.isEmpty {
                Text(logError)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else {
                Text("Shows the latest 200 log lines from Handy's log file and refreshes while this section is open.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    // MARK: - Notices

    private var noticesSection: some View {
        Section {
            if state.notices.isEmpty {
                Text("No active notices.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                ForEach(state.notices) { notice in
                    noticeRow(notice)
                }
                HStack {
                    Spacer()
                    Button("Dismiss All", role: .destructive) {
                        Task { await state.dismissAll(client: client) }
                    }
                    .controlSize(.small)
                }
            }
        } header: {
            Text("Active Notices")
        } footer: {
            Text("Notices report failures that happen in the background. Dismissing clears the notice from the tray and footer.")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private func noticeRow(_ notice: ActiveNotice) -> some View {
        let isError = notice.level == "error"
        return HStack(alignment: .top, spacing: 10) {
            Image(systemName: isError ? "exclamationmark.octagon.fill" : "exclamationmark.triangle.fill")
                .foregroundStyle(isError ? Color.red : Color.orange)
                .padding(.top, 2)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(NoticeTitles.title(for: notice.code))
                        .font(.body.weight(.medium))
                    badge(notice.level.uppercased(), color: isError ? .red : .orange)
                    badge(notice.source.capitalized)
                }
                if let detail = notice.detail, !detail.isEmpty {
                    Text(detail)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 8)
            Button("Dismiss") {
                Task { await state.dismiss(notice, client: client) }
            }
            .controlSize(.small)
        }
        .padding(.vertical, 2)
    }

    private func badge(_ text: String, color: Color = .secondary) -> some View {
        Text(text)
            .font(.caption2.weight(.medium))
            .foregroundStyle(color)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(Capsule().fill(color.opacity(0.14)))
    }

    private func errorBanner(_ error: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(.orange)
            Text(error)
                .font(.callout)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            Button("Dismiss") {
                state.lastError = nil
            }
            .buttonStyle(.plain)
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.orange.opacity(0.10))
    }
}
