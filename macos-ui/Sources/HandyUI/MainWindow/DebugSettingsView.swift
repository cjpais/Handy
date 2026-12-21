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
    @Environment(\.strings) private var t
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    @ViewState private var state: DebugState

    init(
        model: MainWindowModel,
        client: ControlApiClient,
        state: DebugState = DebugState()
    ) {
        self.model = model
        self.client = client
        _state = State(initialValue: state)
    }

    var body: some View {
        VStack(spacing: 0) {
            if let error = state.lastError, !error.isEmpty {
                errorBanner(error)
                Divider()
            }
            RoseSettingsPage {
                foldersSection
                logTailSection
                noticesSection
            }

        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task(id: model.visibleSection) {
            guard model.visibleSection == .debug else { return }
            await state.refresh(client: client)
        }
        .onChange(of: model.noticeRevision) {
            guard model.visibleSection == .debug else { return }
            Task { await state.loadNotices(client: client) }
        }
    }

    // MARK: - Folders

    private var foldersSection: some View {
        RoseSectionCard {
            HStack(spacing: 8) {
                ForEach(OpenFolderKind.allCases) { kind in
                    Button {
                        Task { await state.openFolder(kind, client: client) }
                    } label: {
                        Label(t(kind.title), systemImage: kind.systemImage)
                    }
                }
                Spacer(minLength: 8)
                if let opened = state.openedFolder {
                    Text(t("Opened") + ": " + t(opened.title))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        } header: {
            Text(t("Folders"))
        } footer: {
            Text(t("Opens the selected Handy folder in Finder."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    // MARK: - Live Log Tail

    private var logTailSection: some View {
        RoseSectionCard {
            HStack(spacing: 8) {
                HStack(spacing: 6) {
                    Circle()
                        .fill(RoseGlass.moss)
                        .frame(width: 7, height: 7)
                        .accessibilityHidden(true)
                    Text(t("Recent lines") + ": \(state.logs.count)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 8)
                Button(t("Refresh")) {
                    Task { await state.loadLogs(client: client) }
                }
                .controlSize(.small)
                .disabled(state.loadingLogs)
                Button(state.copiedLogs ? t("Copied") : t("Copy")) {
                    state.copyLogs()
                }
                .controlSize(.small)
                .disabled(state.logs.isEmpty)
            }

            ScrollView {
                if state.logs.isEmpty {
                    Text(state.logError.map { t($0) } ?? t("No log lines available."))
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
            Text(t("Live Log Tail"))
        } footer: {
            if let logError = state.logError, !logError.isEmpty {
                Text(t(logError))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else {
                Text(t("Shows the latest 200 log lines from Handy's log file and refreshes while this section is open."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }

    // MARK: - Notices

    private var noticesSection: some View {
        RoseSectionCard {
            if state.notices.isEmpty {
                Text(t("No active notices."))
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                ForEach(state.notices) { notice in
                    noticeRow(notice)
                }
                HStack {
                    Spacer()
                    Button(t("Dismiss All"), role: .destructive) {
                        Task { await state.dismissAll(client: client) }
                    }
                    .buttonStyle(RosePillButtonStyle(tone: .destructive))
                }
            }
        } header: {
            Text(t("Active Notices"))
        } footer: {
            Text(t("Notices report failures that happen in the background. Dismissing clears the notice from the tray and footer."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private func noticeRow(_ notice: ActiveNotice) -> some View {
        let isError = notice.level == "error"
        return HStack(alignment: .top, spacing: 10) {
            Image(systemName: isError ? "exclamationmark.octagon.fill" : "exclamationmark.triangle.fill")
                .foregroundStyle(isError ? Color.red : RoseGlass.amber)
                .padding(.top, 2)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(NoticeTitles.title(for: notice.code, language: t.language))
                        .font(.body.weight(.medium))
                    badge(t.mode(notice.level).uppercased(), color: isError ? .red : .orange)
                    badge(t.mode(notice.source))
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
            Button(t("Dismiss")) {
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
                .foregroundStyle(RoseGlass.amber)
            Text(t(error))
                .font(.callout)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            Button(t("Dismiss")) {
                state.lastError = nil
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
