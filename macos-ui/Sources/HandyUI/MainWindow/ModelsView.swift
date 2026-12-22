import SwiftUI

struct ModelsView: View {
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

    var body: some View {
        VStack(spacing: 0) {
            engineCard
            let entries = model.filteredModels
            header(count: entries.count)
            Divider()
            if model.loadingModels && model.models.isEmpty {
                LibrarySkeleton()
            } else if model.models.isEmpty && model.lastError?.isEmpty == false {
                ContentUnavailableView(t("Could not load models"), systemImage: "exclamationmark.triangle",
                                       description: Text(t("Retry with ⌘R.")))
            } else if entries.isEmpty {
                emptyState
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 8) {
                        modelGroup(t("Downloaded"), entries: entries.filter(\.isDownloaded))
                        modelGroup(t("Available"), entries: entries.filter { !$0.isDownloaded })
                    }
                    .padding(14)
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .buttonStyle(RosePillButtonStyle())
    }

    @ViewBuilder
    private func modelGroup(_ title: String, entries: [ModelInfo]) -> some View {
        if !entries.isEmpty {
            Text(title.uppercased())
                .font(.caption2.weight(.semibold))
                .tracking(1)
                .foregroundStyle(.secondary)
                .accessibilityAddTraits(.isHeader)
            ForEach(entries) { entry in
                ModelRow(model: model, entry: entry, client: client, isActive: model.selectedModelId == entry.id)
            }
        }
    }

    private var engineCard: some View {
        let loaded = model.modelLoadStatus?.isLoaded == true
        let id = loaded ? model.modelLoadStatus?.currentModel ?? model.selectedModelId : model.selectedModelId
        let engine = model.models.first { $0.id == id || $0.name == id }
        return HStack(spacing: 10) {
            Image(systemName: "cpu.fill").font(.title2).foregroundStyle(RoseGlass.deepRose)
                .symbolEffect(.bounce, value: loaded && motion.enabled ? id : "")
            VStack(alignment: .leading, spacing: 4) {
                Text(t("Active Engine")).font(.caption).foregroundStyle(.secondary)
                Text(engine?.name ?? (id.isEmpty ? t("No Model Selected") : id))
                    .font(.headline)
                    .lineLimit(2)
                    .help(engine?.name ?? id)
                    .fixedSize(horizontal: false, vertical: true)
                if !id.isEmpty {
                    HStack {
                        RosePillChip(text: loaded ? t("Loaded") : t("Selected"), color: loaded ? RoseGlass.moss : RoseGlass.rose)
                        if let engine, engine.sizeMb > 0 {
                            Text(t.size(engine.sizeMb)).font(.caption)
                        }
                    }
                }
            }
            Spacer(minLength: 8)

            Button {
                Task { await model.rescanModels(client: client) }
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: "arrow.clockwise")
                        .symbolEffect(.rotate, isActive: model.isRescanningModels && motion.enabled)
                    Text(t("Rescan"))
                }
            }
            .controlSize(.small)
            .disabled(model.isRescanningModels)
            .accessibilityValue(model.isRescanningModels ? t("Rescanning…") : "")
            .help(t("Rescan local models"))
            .accessibilityHint(t("Rescan local models"))
            .fixedSize()

            Button(t("Unload")) {
                Task { await model.unloadModel(client: client) }
            }
            .controlSize(.small)
            .disabled(model.isUnloadingModel || !loaded)
            .help(t("Unload the active model from memory"))
            .accessibilityHint(t("Unload the active model from memory"))
            .fixedSize()
        }
        .padding(14)
        .modifier(RoseGlassCard(tint: RoseGlass.rose, strength: 0.14, endTint: RoseGlass.moss))
        .padding([.horizontal, .top], 14)
    }

    private func header(count: Int) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            LibrarySearchBar(title: t("Search models"), query: $model.modelsQuery,
                             count: count, loading: model.loadingModels,
                             hasError: model.lastError?.isEmpty == false,
                             refreshTitle: t("Refresh model list")) {
                Task { await model.refreshModels(client: client) }
            }

            HStack(spacing: 8) {
                ViewThatFits(in: .horizontal) {
                    RoseSegmentedPill(title: t("Filter"), selection: $model.modelsFilter,
                                      options: ModelsFilter.allCases) { t($0.title) }
                        .fixedSize()
                    Picker(t("Filter"), selection: $model.modelsFilter) {
                        ForEach(ModelsFilter.allCases) { filter in
                            Text(t(filter.title)).tag(filter)
                        }
                    }
                    .pickerStyle(.menu)
                }
                Spacer(minLength: 0)
                switchMenu
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    @ViewBuilder
    private var switchMenu: some View {
        let alternatives = model.models.filter {
            $0.isDownloaded && $0.id != model.selectedModelId
                && !$0.isDownloading && model.downloadState(for: $0) == nil
        }
        if !alternatives.isEmpty {
            Menu(t("Switch Model")) {
                ForEach(alternatives) { entry in
                    Button(entry.name) {
                        Task { await model.selectModel(entry, client: client) }
                    }
                }
            }
            .controlSize(.small)
            .fixedSize()
        }
    }

    private var emptyState: some View {
        VStack(spacing: 10) {
            Spacer()
            Image(systemName: model.models.isEmpty ? "cpu" : "magnifyingglass")
                .font(.system(size: 34, weight: .regular))
                .foregroundStyle(RoseGlass.deepRose)
                .accessibilityHidden(true)
            Text(model.models.isEmpty ? t("No Models Available") : t("No Matching Models"))
                .font(.headline)
            Text(
                model.models.isEmpty
                    ? t("Models appear once Handy connects.")
                    : t("Try a different search or filter.")
            )
            .font(.callout)
            .foregroundStyle(.secondary)
            if !model.models.isEmpty {
                Button(t("Reset search and filters")) {
                    model.modelsQuery = ""
                    model.modelsFilter = .all
                }
                .buttonStyle(RosePillButtonStyle(tone: .rose))
            }
            Spacer()
        }
        .multilineTextAlignment(.center)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding()
    }
}

private struct ModelRow: View {
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @Bindable var model: MainWindowModel
    let entry: ModelInfo
    let client: ControlApiClient
    let isActive: Bool
    @ViewState private var deletionTarget: ModelInfo?

    private var isDownloading: Bool {
        model.downloadState(for: entry) != nil || entry.isDownloading
    }

    private var canDelete: Bool { entry.isDownloaded && !isDownloading }

    private var isShowingDeleteConfirmation: Binding<Bool> {
        Binding(
            get: { deletionTarget != nil },
            set: { if !$0 { deletionTarget = nil } }
        )
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(entry.name)
                    .font(.headline)
                    .fixedSize(horizontal: false, vertical: true)
                if isActive {
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(RoseGlass.deepRose)
                        .help(t("Active model"))
                        .accessibilityLabel(t("Active model"))
                }
                Spacer(minLength: 4)
                HStack(spacing: 6) {
                    primaryAction
                    if canDelete { deleteAction }
                }
                .fixedSize()
            }

            if !entry.description.isEmpty {
                Text(t(entry.description))
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }

            HStack(spacing: 6) {
                badge(sizeText, color: .secondary)
                if entry.isRecommended { RosePillChip(text: t("Recommended")) }
                if entry.isCustom { RosePillChip(text: t("Custom"), color: RoseGlass.cyan) }
                if entry.supportsTranslation { badge(t("Translates"), color: .secondary) }
            }

            ViewThatFits(in: .horizontal) {
                HStack(spacing: 8) {
                    languages
                    Spacer(minLength: 4)
                    metrics
                }
                VStack(alignment: .leading, spacing: 6) {
                    languages
                    metrics
                }
            }

            if let progress = model.downloadState(for: entry) {
                let percent = Int((progress.progress * 100).rounded())
                VStack(alignment: .leading, spacing: 3) {
                    downloadTrack(progress.progress)
                    HStack {
                        Text(downloadStatusText(progress))
                        Spacer()
                        Text("\(percent)%")
                            .monospacedDigit()
                            .contentTransition(motion.enabled ? .numericText(value: Double(percent)) : .identity)
                            .animation(motion.progress, value: percent)
                    }
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                }
            }
        }
        .padding(12)
        .modifier(RoseGlassCard(tint: RoseGlass.rose, strength: isActive ? 0.10 : 0, highlighted: isActive))
        .modifier(RoseHoverCard())
        .contentShape(Rectangle())
        .contextMenu {
            primaryAction
            if canDelete {
                if !isActive { Divider() }
                deleteAction
            }
        }
        .confirmationDialog(t("Delete model?"), isPresented: isShowingDeleteConfirmation,
                            titleVisibility: .visible, presenting: deletionTarget) { target in
            Button(t("Delete"), role: .destructive) {
                guard canDelete else { return }
                Task { await model.deleteModel(target, client: client) }
            }
            .disabled(!canDelete)
            Button(t("Cancel"), role: .cancel) {}
        } message: { target in
            let size = target.sizeMb > 0 ? t.size(target.sizeMb) : t("Unknown size")
            Text(verbatim: "\(target.name) · \(size)")
        }
    }

    @ViewBuilder
    private var languages: some View {
        if !entry.supportedLanguages.isEmpty {
            Text(languageSummary)
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var metrics: some View {
        HStack(spacing: 10) {
            if entry.accuracyScore > 0 {
                MetricBar(title: t("Accuracy"), value: entry.accuracyScore)
            }
            if entry.speedScore > 0 {
                MetricBar(title: t("Speed"), value: entry.speedScore, color: RoseGlass.cyan)
            }
        }
    }

    private func downloadTrack(_ progress: Float) -> some View {
        GeometryReader { geometry in
            Capsule().fill(.secondary.opacity(0.16))
                .overlay(alignment: .leading) {
                    Capsule()
                        .fill(.linearGradient(colors: [RoseGlass.rose, RoseGlass.cyan],
                                              startPoint: .leading, endPoint: .trailing))
                        .frame(width: geometry.size.width * CGFloat(min(1, max(0, progress))))
                        .animation(motion.progress, value: progress)
                }
        }
        .frame(height: 5)
        .accessibilityHidden(true)
    }

    @ViewBuilder
    private var primaryAction: some View {
        if isDownloading {
            Button(t("Cancel Download")) {
                Task { await model.cancelModelDownload(entry, client: client) }
            }
            .controlSize(.small)
            .help("\(t("Cancel Download")): \(entry.name)")
            .accessibilityHint(entry.name)
        } else if !entry.isDownloaded {
            Button(t("Download")) {
                Task { await model.downloadModel(entry, client: client) }
            }
            .buttonStyle(RosePillButtonStyle(tone: .rose))
            .controlSize(.small)
            .help("\(t("Download")): \(entry.name)")
            .accessibilityHint(entry.name)
        } else if !isActive {
            Button(t("Use")) {
                Task { await model.selectModel(entry, client: client) }
            }
            .buttonStyle(RosePillButtonStyle(tone: .rose))
            .controlSize(.small)
            .help("\(t("Select Model")): \(entry.name)")
            .accessibilityHint(entry.name)
        }
    }

    private var deleteAction: some View {
        Button(t("Delete"), role: .destructive) {
            deletionTarget = entry
        }
        .controlSize(.small)
        .buttonStyle(RosePillButtonStyle(tone: .destructive))
        .help("\(t("Delete")): \(entry.name)")
        .accessibilityHint(entry.name)
    }

    private var sizeText: String {
        guard entry.sizeMb > 0 else { return "—" }
        return t.size(entry.sizeMb)
    }

    private var languageSummary: String {
        let names = entry.supportedLanguages.prefix(3).map { code -> String in
            let name = t.locale.localizedString(forLanguageCode: code) ?? code.uppercased()
            return name.prefix(1).uppercased() + name.dropFirst()
        }
        let remaining = entry.supportedLanguages.count - names.count
        var summary = names.joined(separator: ", ")
        if remaining > 0 {
            summary += " +\(remaining)"
        }
        return summary
    }

    private func downloadStatusText(_ progress: DownloadProgress) -> String {
        if progress.status == "downloading" {
            return progress.progress > 0 ? t("Downloading…") : t("Starting download…")
        }
        return t.mode(progress.status)
    }

    private func badge(_ text: String, color: Color) -> some View {
        Text(text)
            .font(.caption2.weight(.medium))
            .foregroundStyle(color)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(Capsule().fill(Color.primary.opacity(0.07)))
    }
}
