import AppKit
import SwiftUI
import UniformTypeIdentifiers

private extension ControlApiClient {
    func meetingHistoryIDs() async throws -> Set<Int64> {
        let items: [MeetingListItem] = try await get(meetingsPath)
        return Set(items.map(\.id))
    }
}

private struct HistoryFilterPicker: View {
    @Environment(\.strings) private var t
    @Bindable var model: MainWindowModel

    var body: some View {
        ViewThatFits(in: .horizontal) {
            RoseSegmentedPill(title: t("Filter"), selection: $model.historyFilter,
                              options: HistoryFilter.allCases) { t($0.rawValue) }
                .fixedSize()
            Picker(t("Filter"), selection: $model.historyFilter) {
                ForEach(HistoryFilter.allCases, id: \.self) { Text(t($0.rawValue)) }
            }
            .labelsHidden()
            .fixedSize()
        }
    }
}

struct HistoryView: View {
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @ViewState private var showLearningReview = false
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

    @ViewState private var jobs: [Int64: HistoryJobStatus] = [:]
    @ViewState private var watchedFolders: [String] = []
    @ViewState private var showingWatchFolders = false
    @ViewState private var importing = false
    @ViewState private var exporting = false
    @ViewState private var importFailures: [HistoryBatchImport.Failure] = []
    @ViewState private var message: String?
    @ViewState private var meetingError: String?

    private var ramOnly: Bool { model.settings?.privacyModeRamOnly == true }

    private var meetingRevision: Int? {
        model.visibleSection == .history && model.historyFilter == .meetings ? model.historyRevision : nil
    }

    var body: some View {
        VStack(spacing: 0) {
            let entries = model.filteredHistory
            LibrarySearchBar(title: t("Search history"), query: $model.historyQuery,
                             count: entries.count, loading: model.loadingHistory,
                             hasError: meetingError != nil || model.lastError?.isEmpty == false,
                             refreshTitle: t("Refresh history")) {
                Task { await model.refreshHistory(client: client) }
            }
            .padding(.horizontal, 14)
            .padding(.top, 10)
            headerActions(hasEntries: !entries.isEmpty)
                .sheet(isPresented: $showLearningReview) {
                    HistoryLearningReviewView(client: client)
                }
            Divider()
            if model.historyFilter == .meetings, let meetingError {
                ContentUnavailableView(t("Could not load meetings"), systemImage: "exclamationmark.triangle",
                                       description: Text(meetingError))
            } else if (model.historyFilter == .meetings && model.historyMeetingIDs == nil)
                        || (model.loadingHistory && model.history.isEmpty) {
                LibrarySkeleton()
            } else if entries.isEmpty && model.lastError?.isEmpty == false {
                ContentUnavailableView(t("Could not load history"), systemImage: "clock.badge.exclamationmark",
                                       description: Text(t("Retry with ⌘R.")))
            } else if entries.isEmpty && model.historySearchPending && model.visibleSection == .history {
                LibrarySkeleton()
            } else if entries.isEmpty && !model.hasMoreFilteredHistory {
                emptyState
            } else {
                ScrollView {
                    LazyVStack(spacing: 8) {
                        ForEach(entries) { entry in
                            HistoryRow(entry: entry, activeJob: jobs[entry.id], model: model, client: client) { format in
                                Task { await export(entry, format: format) }
                            }
                        }
                        if model.hasMoreFilteredHistory {
                            if entries.isEmpty {
                                Text(t("No matches in loaded history. Load more to check older entries."))
                                    .font(.callout)
                                    .foregroundStyle(.secondary)
                            }
                            Button {
                                Task { await model.loadMoreHistory(client: client) }
                            } label: {
                                if model.loadingMoreHistory {
                                    HStack(spacing: 6) {
                                        ProgressView().controlSize(.small)
                                        Text(t("Loading…"))
                                    }
                                } else {
                                    Text(t("Load More"))
                                }
                            }
                            .buttonStyle(RosePillButtonStyle())
                            .disabled(model.loadingMoreHistory || model.loadingHistory)
                            .padding(.top, 4)
                        }
                    }
                    .scrollTargetLayout()
                    .padding(14)
                }
                .scrollPosition(id: $model.historyScrollID, anchor: .top)
            }
            if let message {
                Text(message)
                    .font(.caption)
                    .textSelection(.enabled)
                    .padding(.horizontal, 14)
                    .padding(.bottom, 6)
            }
            if !importFailures.isEmpty {
                importFailureList
            }
            dropHint
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onDrop(of: [UTType.fileURL], isTargeted: $model.historyDropTargeted) { providers in
            handleDrop(providers)
        }
        .overlay {
            if model.historyDropTargeted {
                dropOverlay
                    .transition(motion.enabled ? .scale(scale: 0.96).combined(with: .opacity) : .identity)
            }
        }
        .animation(motion.reveal, value: model.historyDropTargeted)
        .onChange(of: model.historyCommand, initial: true) {
            guard model.selectedSection == .history, let command = model.historyCommand else { return }
            model.historyCommand = nil
            switch command {
            case .importFiles: Task { await chooseImports() }
            case .export(let format): Task { await export(nil, format: format) }
            }
        }
        .task(id: meetingRevision) {
            meetingError = nil
            guard meetingRevision != nil else { return }
            do {
                let ids = try await client.meetingHistoryIDs()
                guard !Task.isCancelled else { return }
                model.historyMeetingIDs = ids
            } catch {
                if !Task.isCancelled { meetingError = MainWindowModel.errorMessage(error) }
            }
        }
        .task(id: model.visibleSection == .history) {
            guard model.visibleSection == .history else { return }
            while !Task.isCancelled {
                if let active = try? await client.historyJobs(), !Task.isCancelled {
                    let updates = Dictionary(uniqueKeysWithValues: active.map { ($0.entryId, $0.status) })
                    if updates != jobs { jobs = updates }
                }
                try? await Task.sleep(for: .seconds(1))
            }
        }
        .task(id: model.trimmedHistoryQuery) {
            guard model.visibleSection == .history, model.historySearchPending else { return }
            if !model.trimmedHistoryQuery.isEmpty {
                try? await Task.sleep(for: .milliseconds(200))
                guard !Task.isCancelled else { return }
            }
            guard model.historySearchPending else { return }
            await model.refreshHistory(client: client)
        }
    }

    private func headerActions(hasEntries: Bool) -> some View {
        HStack(spacing: 8) {
            HistoryFilterPicker(model: model)
            Spacer(minLength: 0)
            if importing {
                ProgressView().controlSize(.small)
            }
            Button(t("Import…")) {
                Task { await chooseImports() }
            }
            .buttonStyle(RosePillButtonStyle(tone: .rose))
            .disabled(importing || ramOnly)

            Button {
                showLearningReview = true
            } label: {
                Label(t("Learned Corrections"), systemImage: "text.badge.checkmark")
                    .labelStyle(.iconOnly)
            }
            .buttonStyle(RosePillButtonStyle())
            .help(t("Review learned corrections and import vocabulary"))

            Button {
                showingWatchFolders.toggle()
            } label: {
                Label(t("Watched Folders"), systemImage: "folder.badge.gearshape")
                    .labelStyle(.iconOnly)
            }
            .buttonStyle(RosePillButtonStyle())
            .help(t("Watched Folders"))
            .popover(isPresented: $showingWatchFolders) {
                watchEditor.task { await loadWatchedFolders() }
            }

            Menu {
                ForEach(HistoryExportFormat.allCases) { format in
                    Button(format.title) { Task { await export(nil, format: format) } }
                }
            } label: {
                Label(exportTitle, systemImage: "square.and.arrow.up")
                    .labelStyle(.iconOnly)
            }
            .menuStyle(.button)
            .buttonStyle(RosePillButtonStyle())
            .menuIndicator(.hidden)
            .fixedSize()
            .help(exportTitle)
            .disabled(exporting || (!hasEntries && !model.hasMoreFilteredHistory))
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
    }

    private var dropHint: some View {
        Label(ramOnly ? t("File import and watching are paused in RAM-only mode.") : t("Drop audio files or folders"),
              systemImage: "waveform.badge.plus")
            .font(.caption)
            .foregroundStyle(.secondary)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 14)
            .padding(.vertical, 6)
    }

    private var exportTitle: String {
        model.trimmedHistoryQuery.isEmpty && model.historyFilter == .all
            ? t("Export History")
            : t("Export Search Results")
    }

    private var watchEditor: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(t("Watched Folders")).font(.headline)
            Text(t("With HTTP transcription enabled, Handy uploads meeting audio and imported files, including watched folders."))
                .font(.caption)
            Text(t("Handy imports audio from these folders and their subfolders while it runs."))
                .font(.callout)
                .foregroundStyle(.secondary)
            if !watchedFolders.isEmpty {
                ScrollView {
                    VStack(spacing: 6) {
                        ForEach(watchedFolders, id: \.self) { path in
                            HStack {
                                Text(path).lineLimit(2).truncationMode(.middle).help(path)
                                Spacer()
                                Button {
                                    Task { await setWatch(path, watching: false) }
                                } label: {
                                    Label(t("Stop Watching"), systemImage: "minus.circle")
                                        .labelStyle(.iconOnly)
                                }
                                .help(t("Stop Watching"))
                            }
                        }
                    }
                }
                .frame(maxHeight: 180)
            }
            Button(t("Watch Folder…")) {
                Task {
                    let panel = NSOpenPanel()
                    panel.canChooseFiles = false
                    panel.canChooseDirectories = true
                    guard await panel.begin() == .OK, let path = panel.url?.path else { return }
                    await setWatch(path, watching: true)
                }
            }
            .disabled(ramOnly)
        }
        .frame(width: 345)
        .padding()
    }

    private var importFailureList: some View {
        DisclosureGroup(t("Files That Could Not Be Queued")) {
            ScrollView {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(Array(importFailures.enumerated()), id: \.offset) { _, failure in
                        HStack {
                            VStack(alignment: .leading) {
                                Text(failure.path).lineLimit(1).truncationMode(.middle)
                                Text(failure.error).foregroundStyle(.secondary)
                            }
                            Spacer()
                            Button(t("Retry")) { Task { await importPaths([failure.path]) } }
                                .disabled(importing || ramOnly)
                        }
                    }
                }
            }
            .frame(maxHeight: 120)
        }
        .font(.caption)
        .padding(.horizontal, 14)
        .padding(.bottom, 6)
    }

    private func chooseImports() async {
        guard !importing, !ramOnly else { return }
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.audio, .movie] + ["mkv", "webm", "ogg", "opus"]
            .compactMap { UTType(filenameExtension: $0) }
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = true
        guard await panel.begin() == .OK else { return }
        await importPaths(panel.urls.map(\.path))
    }

    private func importPaths(_ paths: [String]) async {
        guard !paths.isEmpty else { return }
        importing = true
        defer { importing = false }
        do {
            let result = try await client.importHistoryPaths(paths)
            let attempted = Set(paths).union(result.failures.map(\.path))
            importFailures.removeAll { attempted.contains($0.path) }
            importFailures.append(contentsOf: result.failures)
            if result.queued == 0 && result.failures.isEmpty {
                message = t("No audio or video files found.")
            } else {
                message = nil
            }
        } catch {
            message = MainWindowModel.errorMessage(error)
        }
    }

    private func loadWatchedFolders() async {
        if let folders = try? await client.historyWatchedFolders() {
            watchedFolders = folders
        }
    }

    private func setWatch(_ path: String, watching: Bool) async {
        do {
            watchedFolders = try await client.setHistoryWatchedFolder(path, watching: watching)
            message = nil
        } catch {
            message = MainWindowModel.errorMessage(error)
        }
    }

    private func export(_ entry: HistoryEntry?, format: HistoryExportFormat) async {
        guard !exporting else { return }
        exporting = true
        defer { exporting = false }
        let query = model.trimmedHistoryQuery
        let filter = model.historyFilter
        guard let destination = await selectHistoryExportDestination(
            entry: entry, format: format, prompt: entry == nil ? t("Choose Export Folder") : t("Export")
        ) else { return }
        do {
            if let entry {
                guard let text = try await historyExportText(entry, format: format, client: client) else {
                    message = t("Segment timing is unavailable for this transcription.")
                    return
                }
                try text.write(to: destination, atomically: true, encoding: .utf8)
                message = t("Transcription exported.")
            } else {
                try await exportSearch(query, filter: filter, to: destination, format: format)
            }
        } catch {
            message = MainWindowModel.errorMessage(error)
        }
    }

    private func exportSearch(_ query: String, filter: HistoryFilter, to destination: URL,
                              format: HistoryExportFormat) async throws {
        let meetingIDs = filter == .meetings ? try await client.meetingHistoryIDs() : []
        var cursor: Int64?
        var exported = 0
        var skipped = 0
        var failed = 0
        repeat {
            let page = try await client.getHistory(limit: 100, cursor: cursor, query: query.isEmpty ? nil : query)
            for entry in page.entries where filter.includes(entry, meetingIDs: meetingIDs) {
                do {
                    guard let text = try await historyExportText(entry, format: format, client: client) else {
                        skipped += 1
                        continue
                    }
                    let url = destination.appendingPathComponent("transcription-\(entry.id).\(format.rawValue)")
                    try Data(text.utf8).write(to: url, options: .withoutOverwriting)
                    exported += 1
                } catch {
                    failed += 1
                }
            }
            cursor = page.hasMore ? page.nextCursor : nil
        } while cursor != nil
        let skipNote = format.requiresTiming ? t("without segment timing") : t("without text")
        message = "\(t("Exported")) \(exported) · \(t("Skipped")) \(skipped) (\(skipNote)) · \(t("Failed")) \(failed)"
    }

    private var emptyState: some View {
        let hasQuery = !model.trimmedHistoryQuery.isEmpty || model.historyFilter != .all
        return VStack(spacing: 10) {
            Spacer()
            Image(systemName: hasQuery ? "magnifyingglass" : "waveform")
                .font(.system(size: 34, weight: .regular))
                .foregroundStyle(RoseGlass.deepRose)
                .accessibilityHidden(true)
            Text(hasQuery ? t("No Matching Transcriptions") : t("No Transcriptions Yet"))
                .font(.headline)
            Text(
                hasQuery
                    ? t("Try another filter or search term.")
                    : t("Dictations and dragged audio files will appear here.")
            )
            .font(.callout)
            .foregroundStyle(.secondary)
            if hasQuery {
                Button(t("Clear search")) {
                    model.historyFilter = .all
                    model.historyQuery = ""
                }
                .buttonStyle(RosePillButtonStyle(tone: .rose))
            }
            Spacer()
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding()
    }

    private var dropOverlay: some View {
        RoundedRectangle(cornerRadius: 12, style: .continuous)
            .strokeBorder(RoseGlass.deepRose, style: StrokeStyle(lineWidth: 2, dash: [6]))
            .background(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .fill(RoseGlass.deepRose.opacity(0.08))
            )
            .overlay {
                Label {
                    Text(t("Drop audio files or folders"))
                } icon: {
                    Image(systemName: "waveform.badge.plus")
                        .symbolEffect(.bounce, options: .nonRepeating, isActive: motion.enabled && model.historyDropTargeted)
                }
                .font(.headline)
                .padding(12)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(Color(nsColor: .controlBackgroundColor))
                )
            }
            .padding(10)
            .allowsHitTesting(false)
    }

    private func handleDrop(_ providers: [NSItemProvider]) -> Bool {
        guard !importing, !ramOnly else { return false }
        let type = UTType.fileURL.identifier
        let paths = providers.filter { $0.hasItemConformingToTypeIdentifier(type) }.map { provider in
            let (stream, continuation) = AsyncStream<String>.makeStream()
            provider.loadDataRepresentation(forTypeIdentifier: type) { data, _ in
                if let data, let url = URL(dataRepresentation: data, relativeTo: nil), url.isFileURL {
                    continuation.yield(url.path)
                }
                continuation.finish()
            }
            return stream
        }
        guard !paths.isEmpty else { return false }
        Task {
            var resolved: [String] = []
            for stream in paths {
                for await path in stream { resolved.append(path) }
            }
            await importPaths(resolved)
            if resolved.isEmpty || (resolved.count != paths.count && message == nil) {
                message = t("Some dropped files could not be opened.")
            }
        }
        return true
    }
}

private struct HistoryRow: View {
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @ViewState private var tool: HistoryRowTool?
    @ViewState private var showingTiming = false
    @ViewState private var showingTranscript = false
    @ViewState private var deletionTarget: HistoryEntry?
    let entry: HistoryEntry
    let activeJob: HistoryJobStatus?
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    let export: (HistoryExportFormat) -> Void

    private var playing: Bool { model.playingHistoryId == entry.id }
    private var copied: Bool { model.copiedHistoryId == entry.id }

    private var isShowingDeleteConfirmation: Binding<Bool> {
        Binding(
            get: { deletionTarget != nil },
            set: { if !$0 { deletionTarget = nil } }
        )
    }

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Button {
                Task { await model.togglePlayback(for: entry, client: client) }
            } label: {
                Image(systemName: playing ? "stop.fill" : "play.fill")
                    .font(.caption.weight(.semibold))
                    .contentTransition(motion.enabled ? .symbolEffect(.replace) : .identity)
                    .animation(motion.snappy, value: playing)
                    .frame(width: 32, height: 24)
                    .background(RoseGlass.rose.opacity(0.19), in: Capsule())
            }
            .buttonStyle(RosePillButtonStyle())
            .help(playing ? t("Stop playback") : t("Play recording"))
            .accessibilityLabel(playing ? t("Stop playback") : t("Play recording"))
            .accessibilityHint(entry.title)
            .disabled(entry.id < 0 || entry.audioPending == true)

            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(entry.title.isEmpty ? t("Untitled") : entry.title)
                        .font(.body.weight(.semibold))
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)
                        .help(entry.title)
                    if entry.saved {
                        Image(systemName: "star.fill")
                            .font(.caption2)
                            .foregroundStyle(RoseGlass.amber)
                            .help(t("Saved"))
                            .accessibilityLabel(t("Saved"))
                    }
                    if playing {
                        playbackMeter
                            .transition(motion.enabled ? .opacity : .identity)
                    }
                    Spacer(minLength: 8)
                    Text(formattedDate)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize()
                }

                transcript

                jobState
                if showingTiming && activeJob == nil {
                    HistorySegmentList(entry: entry, model: model, client: client)
                        .transition(.opacity)
                }

                HStack(spacing: 6) {
                    if let language = entry.language, !language.isEmpty {
                        badge(language.uppercased())
                    }
                    if let source = entry.sourceName, !source.isEmpty {
                        badge(source)
                    }
                    Spacer(minLength: 8)
                    actions.fixedSize()
                }
            }
        }
        .padding(12)
        .modifier(RoseGlassCard(tint: RoseGlass.rose, strength: playing ? 0.13 : 0, highlighted: playing))
        .modifier(RoseHoverCard())
        .animation(motion.snappy, value: playing)
        .contentShape(Rectangle())
        .contextMenu { secondaryActions }
        .confirmationDialog(t("Delete transcription?"), isPresented: isShowingDeleteConfirmation,
                            titleVisibility: .visible, presenting: deletionTarget) { target in
            Button(t("Delete"), role: .destructive) {
                Task { await model.deleteHistoryEntry(target, client: client) }
            }
            Button(t("Cancel"), role: .cancel) {}
        } message: { target in
            let title = target.title.isEmpty ? t("Untitled") : target.title
            Text(title + "\n\n" + t("This also deletes any associated recording and meeting notes."))
        }
        .sheet(item: $tool) { tool in
            switch tool {
            case .correction: HistoryCorrectionView(entry: entry, model: model, client: client)
            case .comparison: HistoryModelComparisonView(entry: entry, client: client)
            }
        }
    }

    @ViewBuilder
    private var transcript: some View {
        if entry.displayText.isEmpty {
            Text(t("No transcription"))
                .font(.callout)
                .foregroundStyle(.secondary)
        } else {
            Button {
                withAnimation(motion.interaction) { showingTranscript.toggle() }
            } label: {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Image(systemName: "chevron.right")
                        .font(.caption2.weight(.semibold))
                        .rotationEffect(.degrees(showingTranscript ? 90 : 0))
                        .accessibilityHidden(true)
                    if showingTranscript {
                        Text(t("Collapse transcription")).transition(.identity)
                    } else {
                        Text(entry.displayText)
                            .transition(.identity)
                            .lineLimit(3)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .font(.callout)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.leading)
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .rosePlainButton()
            .accessibilityHint(showingTranscript ? "" : t("Expand transcription"))

            if showingTranscript {
                Text(entry.displayText)
                    .font(.callout)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
                    .transition(.opacity)
            }
        }
    }

    @ViewBuilder
    private var jobState: some View {
        if let activeJob {
            if activeJob.state == "running" {
                let progress = activeJob.percent ?? 0
                HStack(spacing: 6) {
                    ProgressView(value: Double(progress), total: 100)
                        .frame(maxWidth: 120)
                    Text("\(t("Transcribing…")) \(progress)%")
                }
                .font(.caption)
            } else {
                Text(t("Queued")).font(.caption).foregroundStyle(.secondary)
            }
        } else if entry.jobOutcome?.state == "failed" {
            Text(t("Transcription Failed")).font(.caption.weight(.semibold))
            if let error = entry.jobOutcome?.error {
                Text(error).font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
            }
        } else if entry.jobOutcome?.state == "cancelled" {
            Text(t("Cancelled")).font(.caption).foregroundStyle(.secondary)
        } else if entry.sourceName != nil && entry.transcriptionText.isEmpty {
            Text(t("Transcription unfinished")).font(.caption).foregroundStyle(.secondary)
        }
    }

    @ViewBuilder
    private var playbackMeter: some View {
        if motion.enabled {
            TimelineView(.animation(minimumInterval: 1.0 / 24)) { timeline in
                meterBars(phase: timeline.date.timeIntervalSinceReferenceDate * 8)
            }
            .accessibilityHidden(true)
        } else {
            meterBars(phase: 0)
                .accessibilityHidden(true)
        }
    }

    private func meterBars(phase: Double) -> some View {
        HStack(spacing: 2) {
            ForEach(0..<4) { index in
                Capsule()
                    .fill(.linearGradient(colors: [RoseGlass.rose, RoseGlass.deepRose],
                                          startPoint: .top, endPoint: .bottom))
                    .frame(width: 2, height: 3 + 8 * (1 + sin(phase + Double(index) * 1.7)) / 2)
            }
        }
        .frame(height: 12)
    }

    private var actions: some View {
        HStack(spacing: 6) {
            Button {
                model.copyHistoryEntry(entry)
            } label: {
                actionLabel(copied ? "checkmark" : "doc.on.doc", title: t("Copy"))
                    .contentTransition(motion.enabled ? .symbolEffect(.replace) : .identity)
                    .symbolEffect(.bounce, value: motion.enabled && copied)
                    .foregroundStyle(copied ? RoseGlass.moss : Color.primary)
                    .animation(motion.snappy, value: copied)
            }
            .rosePlainButton()
            .help(t(copied ? "Copied" : "Copy text"))
            .accessibilityLabel(t(copied ? "Copied" : "Copy text"))
            .accessibilityHint(entry.title)
            .disabled(entry.displayText.isEmpty)

            Button {
                Task { await model.toggleSaved(entry, client: client) }
            } label: {
                actionLabel(entry.saved ? "star.fill" : "star", title: entry.saved ? t("Unsave") : t("Save"))
                    .symbolEffect(.bounce, value: motion.enabled && entry.saved)
            }
            .rosePlainButton()
            .help(entry.saved ? t("Remove from saved") : t("Save transcription"))
            .accessibilityLabel(entry.saved ? t("Remove from saved") : t("Save transcription"))
            .accessibilityHint(entry.title)

            Button {
                withAnimation(motion.interaction) { showingTiming.toggle() }
            } label: {
                actionLabel("clock", title: t("Timed Transcript"))
                    .foregroundStyle(showingTiming ? RoseGlass.deepRose : Color.primary)
            }
            .rosePlainButton()
            .help(t("Timed Transcript"))

            Menu {
                secondaryActions
            } label: {
                actionLabel("ellipsis", title: t("Transcription Tools"))
            }
            .menuStyle(.button)
            .rosePlainButton()
            .menuIndicator(.hidden)
            .fixedSize()
            .help(t("Transcription Tools"))
            .accessibilityLabel(t("Transcription Tools"))
        }
    }

    @ViewBuilder
    private var secondaryActions: some View {
        Menu(t("Export"), systemImage: "square.and.arrow.up") {
            ForEach(HistoryExportFormat.allCases) { format in
                Button(format.title) { export(format) }
                    .disabled(format.requiresTiming ? entry.hasTimedSegments != true : entry.displayText.isEmpty)
            }
            if entry.hasTimedSegments != true {
                Text(t("Segment timing is unavailable for this transcription."))
            }
        }

        if activeJob != nil {
            Button(t("Cancel transcription"), systemImage: "xmark") {
                Task { await model.cancelHistoryRetry(entry, client: client) }
            }
        } else {
            Button(t("Retry transcription"), systemImage: "arrow.clockwise") {
                Task { await model.retryHistoryEntry(entry, client: client) }
            }
            .disabled(entry.id < 0 || model.settings?.privacyModeRamOnly == true)
        }

        Button(t("Correct Transcription"), systemImage: "pencil") { tool = .correction }
            .disabled(!entry.canLearnCorrection(ramOnly: model.settings?.privacyModeRamOnly == true))
        Button(t("Compare Local Models"), systemImage: "waveform.path") { tool = .comparison }

        Divider()
        Button(t("Delete transcription"), systemImage: "trash", role: .destructive) {
            deletionTarget = entry
        }
    }

    private func actionLabel(_ systemName: String, title: String) -> some View {
        Label(title, systemImage: systemName)
            .labelStyle(.iconOnly)
            .font(.callout.weight(.medium))
            .frame(width: 28, height: 28)
            .contentShape(Rectangle())
    }

    private func badge(_ text: String) -> some View {
        Text(text)
            .font(.caption2.weight(.medium))
            .lineLimit(1)
            .truncationMode(.middle)
            .help(text)
            .foregroundStyle(.secondary)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(
                Capsule().fill(Color.primary.opacity(0.07))
            )
    }

    private var formattedDate: String {
        guard entry.timestamp > 0 else { return "" }
        let date = Date(timeIntervalSince1970: TimeInterval(entry.timestamp))
        return date.formatted(.dateTime.day().month().hour().minute().locale(t.locale))
    }
}


private enum HistoryRowTool: String, Identifiable {
    case correction
    case comparison

    var id: Self { self }
}

private struct HistorySegmentList: View {
    @Environment(\.strings) private var t
    @ViewState private var segments: [HistoryTimedSegment]?
    @ViewState private var loading = false
    @ViewState private var loadError: String?
    let entry: HistoryEntry
    let model: MainWindowModel
    let client: ControlApiClient

    var body: some View {
        Group {
            if loading {
                ProgressView().controlSize(.small)
            } else if let loadError {
                Text(loadError).foregroundStyle(.secondary)
            } else if let segments, !segments.isEmpty {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 5) {
                        ForEach(segments.indices, id: \.self) { index in
                            let segment = segments[index]
                            Button {
                                Task { await model.playHistoryEntry(entry, at: segment.startMs, client: client) }
                            } label: {
                                HStack(alignment: .firstTextBaseline, spacing: 7) {
                                    Text(historyTimestamp(segment.startMs)).monospacedDigit().foregroundStyle(RoseGlass.deepRose)
                                    Text(segment.text).multilineTextAlignment(.leading)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                            }
                            .rosePlainButton()
                        }
                    }
                }
                .frame(maxHeight: 220)
            } else {
                Text(t("Segment timing is unavailable for this transcription."))
                    .foregroundStyle(.secondary)
            }
        }
        .font(.caption)
        .task(id: entry) {
            segments = nil
            loadError = nil
            guard entry.hasTimedSegments == true else { return }
            loading = true
            defer { loading = false }
            do {
                segments = try await client.historyTimedSegments(id: entry.id)
            } catch {
                if !Task.isCancelled { loadError = MainWindowModel.errorMessage(error) }
            }
        }
    }
}
