import SwiftUI

extension VoiceSessionRecordSummary {
    var date: Date { Date(timeIntervalSince1970: Double(createdAtMs) / 1000) }
}

struct VoiceSessionBrowser: View {
    @Environment(\.strings) private var t
    let model: VoiceModeModel
    let client: ControlApiClient
    @ViewState private var presented = false

    var body: some View {
        Button(t("Recent conversations"), systemImage: "clock.arrow.circlepath") {
            presented.toggle()
        }
        .labelStyle(.iconOnly)
        .controlSize(.small)
        .keyboardShortcut("y", modifiers: .command)
        .help(t("Recent conversations") + " (⌘Y)")
        .popover(isPresented: $presented) {
            VoiceSessionReader(model: model, client: client, initialID: model.sessions.first?.id)
        }
    }
}

struct VoiceSessionReader: View {
    @Environment(\.strings) private var t
    let model: VoiceModeModel
    let client: ControlApiClient
    @ViewState private var selectedID: String?

    init(model: VoiceModeModel, client: ControlApiClient, initialID: String?) {
        self.model = model
        self.client = client
        _selectedID = State(initialValue: initialID)
    }

    var body: some View {
        let sessions = model.sessions
        let index = sessions.firstIndex { $0.id == selectedID } ?? 0
        VStack(alignment: .leading, spacing: 10) {
            if sessions.isEmpty {
                ContentUnavailableView(t("No archived sessions yet."), systemImage: "clock")
            } else {
                let session = sessions[index]
                HStack {
                    Menu {
                        ForEach(sessions) { item in
                            Button(title(item) + " · " + timestamp(item)) { selectedID = item.id }
                        }
                    } label: {
                        Text(title(session)).lineLimit(1)
                    }
                    .frame(maxWidth: .infinity)
                    Button(t("Newer conversation"), systemImage: "chevron.left") {
                        selectedID = sessions[index - 1].id
                    }
                    .keyboardShortcut("[", modifiers: .command)
                    .disabled(index == 0)
                    .help(t("Newer conversation") + " (⌘[)")
                    Button(t("Older conversation"), systemImage: "chevron.right") {
                        selectedID = sessions[index + 1].id
                    }
                    .keyboardShortcut("]", modifiers: .command)
                    .disabled(index == sessions.count - 1)
                    .help(t("Older conversation") + " (⌘])")
                }
                .labelStyle(.iconOnly)
                Text(timestamp(session) + " · " + t.mode(session.mode) + " · " + t("Turns") + ": \(session.turnCount)")
                    .font(.caption).foregroundStyle(.secondary)
                Divider()
                VoiceArchiveDetail(client: client, sessionID: session.id)
                    .id(session.id)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .padding(14)
        .frame(width: 420, height: 380)
    }

    private func title(_ item: VoiceSessionRecordSummary) -> String {
        item.title.isEmpty ? t.mode(item.mode) : item.title
    }

    private func timestamp(_ item: VoiceSessionRecordSummary) -> String {
        item.date.formatted(.dateTime.day().month().year().hour().minute().locale(t.locale))
    }
}

private struct VoiceArchiveDetail: View {
    @Environment(\.strings) private var t
    let client: ControlApiClient
    let sessionID: String
    @ViewState private var content: String?
    @ViewState private var errorMessage: String?
    @ViewState private var retry = 0

    var body: some View {
        Group {
            if let content {
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        if let marker = content.range(of: "\n## Transcript\n\n") {
                            let transcript = content[marker.upperBound...]
                            if !transcript.isEmpty {
                                Text(verbatim: String(transcript)
                                    .replacingOccurrences(of: "### user\n\n", with: t("You") + "\n\n")
                                    .replacingOccurrences(of: "### assistant\n\n", with: "Handy\n\n")
                                    .replacingOccurrences(of: "### user (interrupted)\n\n", with: "\(t("You")) (\(t("Interrupted")))\n\n")
                                    .replacingOccurrences(of: "### assistant (interrupted)\n\n", with: "Handy (\(t("Interrupted")))\n\n"))
                            }
                            DisclosureGroup(t("Plan and diagrams")) {
                                Text(verbatim: String(content[..<marker.lowerBound]))
                            }
                        } else {
                            Text(verbatim: content)
                        }
                    }
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            } else if let errorMessage {
                VStack {
                    Text(errorMessage).foregroundStyle(.secondary)
                    Button(t("Retry")) { retry += 1 }
                }
            } else {
                ProgressView()
            }
        }
        .task(id: retry) {
            errorMessage = nil
            do {
                content = try await client.readVoiceSession(id: sessionID)
            } catch {
                guard !Task.isCancelled else { return }
                errorMessage = MainWindowModel.errorMessage(error)
            }
        }
    }
}
