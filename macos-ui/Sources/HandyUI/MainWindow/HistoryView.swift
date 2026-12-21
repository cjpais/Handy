import AppKit
import SwiftUI
import UniformTypeIdentifiers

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

    private var ramOnly: Bool { model.settings?.privacyModeRamOnly == true }

    var body: some View {
        VStack(spacing: 0) {
            let entries = model.filteredHistory
            LibrarySearchBar(title: t("Search history"), query: $model.historyQuery,
                             count: entries.count, loading: model.loadingHistory,
                             hasError: model.lastError?.isEmpty == false,
                             refreshTitle: t("Refresh history")) {
                Task { await model.refreshHistory(client: client) }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            Divider()
            if model.loadingHistory && model.history.isEmpty {
                LibrarySkeleton()
            } else if model.history.isEmpty && model.lastError?.isEmpty == false {
                ContentUnavailableView(t("Could not load history"), systemImage: "clock.badge.exclamationmark",
                                       description: Text(t("Retry with ⌘R.")))
            } else if entries.isEmpty && !model.historyHasMore {
                emptyState
            } else {
                ScrollView {
                    LazyVStack(spacing: 8) {
                        ForEach(entries) { entry in
                            HistoryRow(entry: entry, activeJob: jobs[entry.id], model: model, client: client) { format in
                                Task { await export(entry, format: format) }
                            }
                        }
                        if model.historyHasMore {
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
            dropStrip
                .sheet(isPresented: $showLearningReview) {
                    HistoryLearningReviewView(client: client)
                }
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
        .task(id: model.visibleSection == .history) {
            guard model.visibleSection == .history else { return }
            while !Task.isCancelled {
                if let active = try? await client.historyJobs() {
                    jobs = Dictionary(uniqueKeysWithValues: active.map { ($0.entryId, $0.status) })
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

    private var dropStrip: some View {
        HStack(spacing: 8) {
            if importing {
                ProgressView().controlSize(.small)
            }
            Label(ramOnly ? t("File import and watching are paused in RAM-only mode.") : t("Drop audio files or folders"),
                  systemImage: "waveform.badge.plus")
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
            Button(t("Import…")) {
                Task { await chooseImports() }
            }
            .buttonStyle(RosePillButtonStyle(tone: .rose))
            .keyboardShortcut("o")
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
            .menuStyle(.borderlessButton)
            .fixedSize()
            .help(exportTitle)
            .disabled(exporting || model.filteredHistory.isEmpty)
        }
        .padding(8)
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(
            RoseGlass.deepRose.opacity(0.30), style: StrokeStyle(lineWidth: 1, dash: [5, 4])
        ))
        .padding(.horizontal, 14)
        .padding(.bottom, 10)
    }

    private var exportTitle: String {
        model.historyQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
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
        let query = model.historyQuery.trimmingCharacters(in: .whitespacesAndNewlines)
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
                try await exportSearch(query, to: destination, format: format)
            }
        } catch {
            message = MainWindowModel.errorMessage(error)
        }
    }

    private func exportSearch(_ query: String, to destination: URL, format: HistoryExportFormat) async throws {
        var cursor: Int64?
        var exported = 0
        var skipped = 0
        var failed = 0
        repeat {
            let page = try await client.getHistory(limit: 100, cursor: cursor, query: query.isEmpty ? nil : query)
            for entry in page.entries {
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
        let hasQuery = !model.historyQuery.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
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
                    ? t("Try a different search term.")
                    : t("Dictations and dragged audio files will appear here.")
            )
            .font(.callout)
            .foregroundStyle(.secondary)
            if hasQuery {
                Button(t("Clear search")) { model.historyQuery = "" }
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
    @ViewState private var retryCount = 0
    @ViewState private var tool: HistoryRowTool?
    @ViewState private var showingTiming = false
    let entry: HistoryEntry
    let activeJob: HistoryJobStatus?
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    let export: (HistoryExportFormat) -> Void

    private var playing: Bool { model.playingHistoryId == entry.id }
    private var copied: Bool { model.copiedHistoryId == entry.id }

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Button {
                Task { await model.togglePlayback(for: entry, client: client) }
            } label: {
                Image(systemName: playing ? "stop.fill" : "play.fill")
                    .font(.system(size: 11, weight: .semibold))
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

                Text(entry.displayText.isEmpty ? t("No transcription") : entry.displayText)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(3)
                    .fixedSize(horizontal: false, vertical: true)

                jobState
                if showingTiming && activeJob == nil {
                    HistorySegmentList(entry: entry, model: model, client: client)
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
        .sheet(item: $tool) { tool in
            switch tool {
            case .correction: HistoryCorrectionView(entry: entry, model: model, client: client)
            case .comparison: HistoryModelComparisonView(entry: entry, client: client)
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
        HStack(spacing: 2) {
            Button {
                model.copyHistoryEntry(entry)
            } label: {
                HStack(spacing: 4) {
                    actionLabel(copied ? "checkmark" : "doc.on.doc", title: t("Copy"))
                        .contentTransition(motion.enabled ? .symbolEffect(.replace) : .identity)
                        .symbolEffect(.bounce, value: motion.enabled && copied)
                    if copied { Text(t("Copied")) }
                }
                .animation(motion.snappy, value: copied)
            }
            .buttonStyle(RosePillButtonStyle(tone: copied ? .moss : .neutral))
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
            .buttonStyle(RosePillButtonStyle())
            .help(entry.saved ? t("Remove from saved") : t("Save transcription"))
            .accessibilityLabel(entry.saved ? t("Remove from saved") : t("Save transcription"))
            .accessibilityHint(entry.title)

            Button {
                showingTiming.toggle()
            } label: {
                actionLabel("clock", title: t("Timed Transcript"))
            }
            .buttonStyle(RosePillButtonStyle(tone: showingTiming ? .rose : .neutral))
            .help(t("Timed Transcript"))

            Menu {
                ForEach(HistoryExportFormat.allCases) { format in
                    Button(format.title) { export(format) }
                        .disabled(format.requiresTiming ? entry.hasTimedSegments != true : entry.displayText.isEmpty)
                }
                if entry.hasTimedSegments != true {
                    Text(t("Segment timing is unavailable for this transcription."))
                }
            } label: {
                actionLabel("square.and.arrow.up", title: t("Export"))
            }
            .menuStyle(.borderlessButton)
            .fixedSize()
            .help(t("Export"))

            if activeJob != nil {
                Button {
                    Task { await model.cancelHistoryRetry(entry, client: client) }
                } label: {
                    actionLabel("xmark", title: t("Cancel transcription"))
                }
                .buttonStyle(RosePillButtonStyle())
                .help(t("Cancel transcription"))
            } else {
                Button {
                    if motion.enabled { retryCount += 1 }
                    Task { await model.retryHistoryEntry(entry, client: client) }
                } label: {
                    actionLabel("arrow.clockwise", title: t("Retry"))
                        .symbolEffect(.bounce, value: retryCount)
                }
                .buttonStyle(RosePillButtonStyle())
                .help(t("Retry transcription"))
                .accessibilityHint(entry.title)
                .disabled(entry.id < 0 || model.settings?.privacyModeRamOnly == true)
            }

            Menu {
                Button(t("Correct Transcription"), systemImage: "pencil") { tool = .correction }
                    .disabled(!entry.canLearnCorrection(ramOnly: model.settings?.privacyModeRamOnly == true))
                Button(t("Compare Local Models"), systemImage: "waveform.path") { tool = .comparison }
            } label: {
                actionLabel("ellipsis", title: t("Transcription Tools"))
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .help(t("Transcription Tools"))
            .accessibilityLabel(t("Transcription Tools"))

            Button(role: .destructive) {
                Task { await model.deleteHistoryEntry(entry, client: client) }
            } label: {
                actionLabel("trash", title: t("Delete"))
            }
            .buttonStyle(RosePillButtonStyle(tone: .destructive))
            .help(t("Delete transcription"))
            .accessibilityLabel(t("Delete transcription"))
            .accessibilityHint(entry.title)
        }
    }

    private func actionLabel(_ systemName: String, title: String) -> some View {
        Label(title, systemImage: systemName)
            .labelStyle(.iconOnly)
            .font(.system(size: 12, weight: .medium))
            .frame(width: 24, height: 22)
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
                        ForEach(Array(segments.enumerated()), id: \.offset) { _, segment in
                            Button {
                                Task { await model.playHistoryEntry(entry, at: segment.startMs, client: client) }
                            } label: {
                                HStack(alignment: .firstTextBaseline, spacing: 7) {
                                    Text(historyTimestamp(segment.startMs)).monospacedDigit().foregroundStyle(RoseGlass.deepRose)
                                    Text(segment.text).multilineTextAlignment(.leading)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading)
                            }
                            .buttonStyle(.plain)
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
