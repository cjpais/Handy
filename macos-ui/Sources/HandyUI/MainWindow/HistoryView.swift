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
            header
            Divider()
            if model.filteredHistory.isEmpty {
                emptyState
            } else {
                ScrollView {
                    LazyVStack(spacing: 8) {
                        ForEach(model.filteredHistory) { entry in
                            HistoryRow(entry: entry, model: model, client: client)
                        }
                    }
                    .padding(14)
                }
            }
            dropStrip
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onDrop(of: [UTType.fileURL], isTargeted: dropTargetBinding) { providers in
            handleDrop(providers)
        }
        .overlay {
            if model.historyDropTargeted {
                dropOverlay
                    .transition(motion.enabled ? .scale(scale: 0.96).combined(with: .opacity) : .identity)
            }
        }
        .animation(motion.reveal, value: model.historyDropTargeted)
    }

    private var header: some View {
        HStack(spacing: 10) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(.secondary)
                TextField(t("Search history"), text: $model.historyQuery)
                    .textFieldStyle(.plain)
                if !model.historyQuery.isEmpty {
                    Button {
                        model.historyQuery = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                    .help(t("Clear search"))
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(Color.primary.opacity(0.06))
            )

            RosePillChip(text: String(model.filteredHistory.count))
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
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
                Label(t("Drop audio file to transcribe"), systemImage: "plus")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .labelStyle(.titleAndIcon)
                    .lineLimit(1)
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
        VStack(spacing: 10) {
            Spacer()
            Image(systemName: model.history.isEmpty ? "waveform" : "magnifyingglass")
                .font(.system(size: 34, weight: .regular))
                .foregroundStyle(.tertiary)
            Text(model.history.isEmpty ? t("No Transcriptions Yet") : t("No Matching Transcriptions"))
                .font(.headline)
            Text(
                model.history.isEmpty
                    ? t("Dictations and dragged audio files will appear here.")
                    : t("Try a different search term.")
            )
            .font(.callout)
            .foregroundStyle(.secondary)
            Spacer()
        }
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

    private var dropTargetBinding: Binding<Bool> {
        Binding(
            get: { model.historyDropTargeted },
            set: { model.historyDropTargeted = $0 }
        )
    }

    private func handleDrop(_ providers: [NSItemProvider]) -> Bool {
        guard let provider = providers.first else { return false }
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

            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(entry.title.isEmpty ? t("Untitled") : entry.title)
                        .font(.body.weight(.medium))
                        .lineLimit(1)
                    if entry.saved {
                        Image(systemName: "star.fill")
                            .font(.caption2)
                            .foregroundStyle(RoseGlass.amber)
                            .help(t("Saved"))
                    }
                    if playing {
                        playbackMeter
                            .transition(motion.enabled ? .opacity : .identity)
                    }
                    Spacer(minLength: 8)
                    Text(formattedDate)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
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
                    actions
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

            Button {
                Task { await model.toggleSaved(entry, client: client) }
            } label: {
                actionLabel(entry.saved ? "star.fill" : "star", title: entry.saved ? t("Unsave") : t("Save"))
                    .symbolEffect(.bounce, value: motion.enabled && entry.saved)
            }
            .buttonStyle(RosePillButtonStyle())
            .help(entry.saved ? t("Remove from saved") : t("Save transcription"))
            .accessibilityLabel(entry.saved ? t("Remove from saved") : t("Save transcription"))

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

            Button(role: .destructive) {
                Task { await model.deleteHistoryEntry(entry, client: client) }
            } label: {
                actionLabel("trash", title: t("Delete"))
            }
            .buttonStyle(RosePillButtonStyle(tone: .destructive))
            .help(t("Delete transcription"))
            .accessibilityLabel(t("Delete transcription"))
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
