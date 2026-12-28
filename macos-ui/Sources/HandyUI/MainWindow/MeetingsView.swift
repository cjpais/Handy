import SwiftUI

struct MeetingsView: View {
    @Environment(\.strings) private var t
    @Bindable var model: MeetingsModel

    let client: ControlApiClient
    let openHistory: (String) -> Void

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            if let error = model.error {
                HStack {
                    Label(t(error), systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.secondary)
                    Spacer()
                    Button(t("Dismiss")) { model.error = nil }.rosePlainButton()
                }
                .padding(12)
                Divider()
            }
            HSplitView {
                library.frame(minWidth: 160, idealWidth: 210, maxWidth: 280)
                detail.frame(minWidth: 350, maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        #if !HANDY_PREVIEW
        .task { await model.observe(client: client) }
        .task(id: model.query) { await model.refreshList(client: client) }
        .task(id: model.selectedID) { await model.refreshDetail(client: client) }
        #endif
        .onDisappear { model.stopPlayback() }
        .confirmationDialog(t("Save meeting recording?"), isPresented: $model.confirmSave, titleVisibility: .visible) {
            Button(t("Save and Transcribe")) {
                Task { await model.save(client: client, defaultTitle: t("Meeting recording")) }
            }
        } message: {
            Text(t("Handy will save the recording and queue it for transcription. If HTTP transcription is enabled when processing starts, Handy may send the audio to the configured server. The server may retain audio it receives."))
        }
    }

    private var saveUnconfirmed: Bool {
        if case .saveUnconfirmed = model.captureState { return true }
        return false
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 9) {
            if model.configuration?.ramOnly == true {
                Text(t("Meeting recording is unavailable in RAM-only mode."))
                    .font(.callout).foregroundStyle(.secondary)
            }
            HStack {
                switch model.captureState {
                case .idle:
                    TextField(t("Meeting title"), text: $model.title).frame(maxWidth: 260)
                    Button(t("Start Recording"), systemImage: "record.circle") {
                        Task { await model.start(client: client) }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(model.configuration?.ramOnly != false)
                case .starting:
                    ProgressView().controlSize(.small)
                    Text(t("Starting recording…"))
                    Button(t("Cancel")) { model.discard() }
                case .recording(let date):
                    Label(t("Recording microphone and system audio"), systemImage: "record.circle.fill")
                        .foregroundStyle(.red)
                    Text(date, style: .timer).monospacedDigit()
                    Button(t("Stop Recording"), systemImage: "stop.fill") {
                        Task { await model.stop() }
                    }
                    .buttonStyle(.borderedProminent)
                    Button(t("Discard Recording")) { model.confirmDiscard = true }
                case .stopping:
                    ProgressView().controlSize(.small)
                    Text(t("Stopping recording…"))
                    Button(t("Discard Recording")) { model.confirmDiscard = true }
                case .preparing:
                    ProgressView().controlSize(.small)
                    Text(t("Preparing recording…"))
                    Button(t("Discard Recording")) { model.confirmDiscard = true }
                case .committing:
                    ProgressView().controlSize(.small)
                    Text(t("Saving and queuing transcription…"))
                case .ready:
                    Button(t("Save Recording")) { model.confirmSave = true }
                        .buttonStyle(.borderedProminent)
                    Button(t("Discard Recording")) { model.confirmDiscard = true }
                case .saveUnconfirmed:
                    Button(t("Retry Saving Recording")) { model.confirmSave = true }
                        .buttonStyle(.borderedProminent)
                    Button(t("Discard Local Copy")) { model.confirmDiscard = true }
                }
            }
            if case .idle = model.captureState, model.configuration?.ramOnly == false {
                Text(t("Records the microphone and system audio for up to one hour. The selected transcription model processes the recording."))
                    .font(.caption).foregroundStyle(.secondary)
            }
            if saveUnconfirmed {
                Text(t("Handy could not confirm the save. If the save succeeded, the server may already have received the audio."))
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
        .padding(14)
        .confirmationDialog(t(saveUnconfirmed ? "Discard the local copy?" : "Discard the recording?"),
                            isPresented: $model.confirmDiscard, titleVisibility: .visible) {
            if saveUnconfirmed {
                Button(t("Discard Local Copy"), role: .destructive) { model.releaseCapture() }
            } else {
                Button(t("Discard Recording"), role: .destructive) { model.discard() }
            }
            Button(t("Cancel"), role: .cancel) {}
        } message: {
            if saveUnconfirmed {
                Text(t("You will lose the option to retry. A copy may already have been saved."))
            }
        }
    }

    private var library: some View {
        VStack(spacing: 0) {
            TextField(t("Search meetings"), text: $model.query)
                .textFieldStyle(.roundedBorder)
                .padding(9)
            Divider()
            List(selection: Binding(get: { model.selectedID }, set: { model.select($0) })) {
                ForEach(model.items) { item in
                    VStack(alignment: .leading, spacing: 3) {
                        Text(item.title).lineLimit(2)
                        Text(Date(timeIntervalSince1970: TimeInterval(item.timestamp)), format: .dateTime.month().day().hour().minute())
                            .font(.caption).foregroundStyle(.secondary)
                    }
                    .tag(item.id)
                }
            }
            .listStyle(.sidebar)
        }
    }

    @ViewBuilder private var detail: some View {
        if let meeting = model.selected {
            let shareableText = meeting.shareableNotesText(
                decisionsTitle: t("Decisions"),
                actionItemsTitle: t("Action Items")
            )
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    HStack {
                        Text(meeting.title).font(.title2.bold())
                        Spacer()
                        if !shareableText.isEmpty {
                            ShareLink(item: shareableText) {
                                Image(systemName: "square.and.arrow.up")
                            }
                            .help(t("Share"))
                            .accessibilityLabel(t("Share"))
                        }
                        Menu {
                            Button(t("Open in History")) {
                                openHistory(meeting.sourceName)
                            }
                            .disabled(model.isBusy)
                            Button(t("Play Recording")) {
                                Task { await model.play(id: meeting.historyID, at: 0, client: client) }
                            }
                            Button(t("Stop Playback")) { model.stopPlayback() }
                            Button(t("Delete Meeting"), role: .destructive) { model.confirmDelete = true }
                        } label: {
                            Image(systemName: "ellipsis.circle")
                        }
                        .accessibilityLabel(t("Meeting Actions"))
                    }
                    transcript(meeting)
                    speakers(meeting)
                    notes(meeting)
                }
                .padding(16)
            }
            .confirmationDialog(t("Delete the meeting, recording, and transcript?"), isPresented: $model.confirmDelete,
                                titleVisibility: .visible) {
                Button(t("Delete Meeting"), role: .destructive) {
                    Task { await model.delete(meeting.historyID, client: client) }
                }
            }
            .alert(t("Generate Meeting Notes?"), isPresented: $model.confirmNotes) {
                Button(t("Cancel"), role: .cancel) { model.pendingNotesProvider = nil }
                Button(t("Generate Notes")) { Task { await model.generateNotes(for: meeting, client: client) } }
            } message: {
                if let provider = model.pendingNotesProvider {
                    Text(String(format: t("Send the meeting transcript to %@ using %@?"), provider.label, provider.model))
                }
            }
        } else {
            ContentUnavailableView(t(model.query.isEmpty ? "Select a meeting" : "No matching meetings"),
                                   systemImage: "waveform.badge.mic")
        }
    }

    private func transcript(_ meeting: MeetingRecord) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(t("Transcript")).font(.headline)
            if meeting.transcript.isEmpty {
                Text(t("The transcript is pending or unavailable.")).foregroundStyle(.secondary)
                HStack {
                    Button(t("Retry Transcription")) {
                        Task { await model.command("/v1/history/\(meeting.historyID)/retry", client: client) }
                    }
                    .disabled(model.configuration?.ramOnly != false)
                    Button(t("Cancel Transcription")) {
                        Task {
                            do {
                                _ = try await client.cancelHistoryRetry(id: meeting.historyID)
                            } catch { model.error = MainWindowModel.errorMessage(error) }
                        }
                    }
                }
            } else {
                Text(meeting.transcript).textSelection(.enabled)
                DisclosureGroup(t("Timed Transcript")) {
                    MeetingTimelineView(meeting: meeting, client: client) { start in
                        Task { await model.play(id: meeting.historyID, at: start, client: client) }
                    }
                }
                .id(meeting.historyID)
            }
        }
    }

    private func speakers(_ meeting: MeetingRecord) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(t("Speaker Turns")).font(.headline)
            if let turns = meeting.speakerTurns {
                if turns.isEmpty { Text(t("No speaker turns detected.")).foregroundStyle(.secondary) }
                let speakerIDs = Set(turns.map(\.speakerID)).sorted()
                ForEach(speakerIDs, id: \.self) { id in
                    HStack {
                        let name = Binding(
                            get: { model.nameDrafts[id] ?? meeting.speakerNames[String(id)] ?? "" },
                            set: { model.nameDrafts[id] = String($0.prefix(120)) }
                        )
                        TextField(anonymousName(id), text: name).frame(maxWidth: 240)
                        Button(t("Confirm Name")) {
                            Task { await model.setName(speakerID: id, name: name.wrappedValue, in: meeting, client: client) }
                        }
                        .disabled(model.nameDrafts[id] == nil || model.configuration?.ramOnly != false)
                    }
                }
                LazyVStack(alignment: .leading, spacing: 5) {
                    ForEach(Array(turns.enumerated()), id: \.offset) { _, turn in
                        Button {
                            Task { await model.play(id: meeting.historyID, at: turn.startMs, client: client) }
                        } label: {
                            HStack {
                                Image(systemName: "play.circle")
                                Text("\(timestamp(turn.startMs)) – \(timestamp(turn.endMs))")
                                    .monospacedDigit().foregroundStyle(.secondary)
                                Text(meeting.speakerNames[String(turn.speakerID)] ?? anonymousName(turn.speakerID))
                            }
                        }
                        .rosePlainButton()
                    }
                }
            } else if meeting.speakerRunning {
                HStack {
                    ProgressView().controlSize(.small)
                    Text(t("Detecting speakers locally…"))
                    Button(t("Cancel")) { run(meeting, "cancel-speakers") }
                }
            } else {
                if meeting.speakerError { Text(t("Speaker analysis failed.")).foregroundStyle(.secondary) }
                if model.configuration?.modelReady == true {
                    Button(t("Detect Speakers")) { run(meeting, "speakers") }
                        .disabled(model.configuration?.ramOnly != false)
                } else if model.configuration?.modelDownloading == true {
                    HStack {
                        ProgressView().controlSize(.small)
                        Text(t("Downloading speaker model…"))
                        Button(t("Cancel")) {
                            Task { await model.command("\(meetingsPath)/model/cancel", client: client) }
                        }
                    }
                } else {
                    Button(t("Download Speaker Model")) {
                        Task { await model.command("\(meetingsPath)/model/download", client: client) }
                    }
                    .disabled(model.configuration?.ramOnly != false)
                    if model.configuration?.modelDownloadFailed == true {
                        Text(t("Speaker model download failed. Try again."))
                            .font(.caption).foregroundStyle(.secondary)
                    }
                    Text(t("Sortformer runs locally and labels up to four speakers."))
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
        }
    }

    private func notes(_ meeting: MeetingRecord) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(t("Meeting Notes")).font(.headline)
            if let notes = meeting.notes {
                Text(notes.summary).textSelection(.enabled)
                noteList(t("Decisions"), items: notes.decisions)
                noteList(t("Action Items"), items: notes.actionItems)
            }
            if meeting.notesError { Text(t("The post-processing provider could not generate meeting notes.")).foregroundStyle(.secondary) }
            if meeting.notesRunning {
                HStack {
                    ProgressView().controlSize(.small)
                    Text(t("Generating meeting notes…"))
                    Button(t("Cancel")) { run(meeting, "cancel-notes") }
                }
            } else if let provider = model.configuration?.provider {
                Button(t(meeting.notes == nil ? "Generate Notes" : "Regenerate Notes")) {
                    model.pendingNotesProvider = provider
                    model.confirmNotes = true
                }
                .disabled(meeting.transcript.isEmpty || model.configuration?.ramOnly != false)
            } else {
                Text(t("Choose a chat completion provider and model in Post-Processing to generate notes."))
                    .foregroundStyle(.secondary)
            }
        }
    }

    private func noteList(_ title: String, items: [String]) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.subheadline.bold())
            if items.isEmpty {
                Text(t("None recorded")).foregroundStyle(.secondary)
            }
            ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                Text("• \(item)").textSelection(.enabled)
            }
        }
    }

    private func run(_ meeting: MeetingRecord, _ action: String) {
        Task { await model.command("\(meetingsPath)/\(meeting.historyID)/\(action)", client: client) }
    }

    private func anonymousName(_ id: Int) -> String { String(format: t("Speaker %lld"), Int64(id + 1)) }

    private func timestamp(_ milliseconds: Int64) -> String {
        let seconds = milliseconds / 1000
        return String(format: "%02lld:%02lld.%03lld", seconds / 60, seconds % 60, milliseconds % 1000)
    }
}
