import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct HistoryView: View {
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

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
                            HistoryRow(entry: entry, model: model, client: client)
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
            dropStrip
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
        HStack {
            if model.isTranscribingFile {
                ProgressView()
                    .controlSize(.small)
                Text(t("Transcribing…"))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else {
                Label(t("Drop audio file to transcribe"), systemImage: "waveform.badge.plus")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Button(t("Choose File…")) {
                    let panel = NSOpenPanel()
                    panel.allowedContentTypes = [.audio, .movie]
                    panel.begin { response in
                        guard response == .OK, let path = panel.url?.path else { return }
                        Task { await model.transcribeFile(path: path, client: client) }
                    }
                }
                .buttonStyle(RosePillButtonStyle(tone: .rose))
                .keyboardShortcut("o")
                .help(t("Choose a file to transcribe"))
                .accessibilityHint(t("Choose a file to transcribe"))
                .fixedSize()
            }
        }
        .frame(maxWidth: .infinity)
        .padding(8)
        .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(
            RoseGlass.deepRose.opacity(0.30), style: StrokeStyle(lineWidth: 1, dash: [5, 4])
        ))
        .padding(.horizontal, 14)
        .padding(.bottom, 10)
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
                    Text(model.isTranscribingFile ? t("Transcribing audio file…") : t("Drop audio file to transcribe"))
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
        guard !model.isTranscribingFile, let provider = providers.first else { return false }
        let typeIdentifier = UTType.fileURL.identifier
        if provider.hasItemConformingToTypeIdentifier(typeIdentifier) {
            provider.loadDataRepresentation(forTypeIdentifier: typeIdentifier) { data, _ in
                guard let data, let url = URL(dataRepresentation: data, relativeTo: nil) else { return }
                let path = url.path
                Task { @MainActor in
                    await model.transcribeFile(path: path, client: client)
                }
            }
            return true
        }
        if provider.hasItemConformingToTypeIdentifier(UTType.movie.identifier)
            || provider.hasItemConformingToTypeIdentifier(UTType.audio.identifier)
        {
            provider.loadItem(forTypeIdentifier: UTType.audio.identifier, options: nil) { item, _ in
                let url: URL?
                if let item = item as? URL {
                    url = item
                } else if let item = item as? Data {
                    url = URL(dataRepresentation: item, relativeTo: nil)
                } else {
                    url = nil
                }
                guard let path = url?.path else { return }
                Task { @MainActor in
                    await model.transcribeFile(path: path, client: client)
                }
            }
            return true
        }
        return false
    }
}

private struct HistoryRow: View {
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @ViewState private var retryCount = 0
    let entry: HistoryEntry
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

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
                if motion.enabled { retryCount += 1 }
                Task { await model.retryHistoryEntry(entry, client: client) }
            } label: {
                actionLabel("arrow.clockwise", title: t("Retry"))
                    .symbolEffect(.bounce, value: retryCount)
            }
            .buttonStyle(RosePillButtonStyle())
            .help(t("Retry transcription"))
            .accessibilityLabel(t("Retry transcription"))
            .accessibilityHint(entry.title)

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
