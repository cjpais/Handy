import SwiftUI

struct ModelsView: View {
    @Environment(\.strings) private var t
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

    var body: some View {
        VStack(spacing: 0) {
            engineCard
            header
            Divider()
            if model.filteredModels.isEmpty {
                emptyState
            } else {
                List {
                    if !model.downloadedModels.isEmpty {
                        Section {
                            ForEach(model.downloadedModels) { entry in
                                ModelRow(
                                    model: model,
                                    entry: entry,
                                    client: client,
                                    isActive: model.selectedModelId == entry.id
                                )
                            }
                        } header: {
                            Text(t("Downloaded"))
                                .font(.subheadline.weight(.semibold))
                        }
                    }
                    if !model.availableModels.isEmpty {
                        Section {
                            ForEach(model.availableModels) { entry in
                                ModelRow(
                                    model: model,
                                    entry: entry,
                                    client: client,
                                    isActive: model.selectedModelId == entry.id
                                )
                            }
                        } header: {
                            Text(t("Available"))
                                .font(.subheadline.weight(.semibold))
                        }
                    }
                }
                .listStyle(.inset)
                .scrollContentBackground(.hidden)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var engineCard: some View {
        let loaded = model.modelLoadStatus?.isLoaded == true
        let id = loaded ? model.modelLoadStatus?.currentModel ?? model.selectedModelId : model.selectedModelId
        let engine = model.models.first { $0.id == id || $0.name == id }
        return HStack(spacing: 10) {
            Image(systemName: "cpu.fill").font(.title2).foregroundStyle(RoseGlass.deepRose)
            VStack(alignment: .leading, spacing: 4) {
                Text(t("Active Engine")).font(.caption).foregroundStyle(.secondary)
                Text(engine?.name ?? (id.isEmpty ? t("No Model Selected") : id)).font(.headline).lineLimit(1)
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
                    if model.isRescanningModels {
                        ProgressView()
                            .controlSize(.mini)
                    }
                    Text(t("Rescan"))
                }
            }
            .controlSize(.small)
            .disabled(model.isRescanningModels)
            .help(t("Rescan local models"))

            Button(t("Unload")) {
                Task { await model.unloadModel(client: client) }
            }
            .controlSize(.small)
            .disabled(model.isUnloadingModel)
            .help(t("Unload the active model from memory"))
        }
        .padding(14)
        .modifier(RoseGlassCard(tint: RoseGlass.rose, strength: 0.10))
        .padding([.horizontal, .top], 14)
    }

    private var header: some View {
        VStack(spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(.secondary)
                TextField(t("Search models"), text: $model.modelsQuery)
                    .textFieldStyle(.plain)
                if !model.modelsQuery.isEmpty {
                    Button {
                        model.modelsQuery = ""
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

            HStack(spacing: 8) {
                Picker(t("Filter"), selection: $model.modelsFilter) {
                    ForEach(ModelsFilter.allCases) { filter in
                        Text(t(filter.title)).tag(filter)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(maxWidth: .infinity)
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
    }

    private var emptyState: some View {
        VStack(spacing: 10) {
            Spacer()
            Image(systemName: model.models.isEmpty ? "cpu" : "magnifyingglass")
                .font(.system(size: 34, weight: .regular))
                .foregroundStyle(.tertiary)
            Text(model.models.isEmpty ? t("No Models Available") : t("No Matching Models"))
                .font(.headline)
            Text(
                model.models.isEmpty
                    ? t("Models appear once Handy connects.")
                    : t("Try a different search or filter.")
            )
            .font(.callout)
            .foregroundStyle(.secondary)
            Spacer()
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding()
    }
}

private struct ModelRow: View {
    @Environment(\.strings) private var t
    @Bindable var model: MainWindowModel
    let entry: ModelInfo
    let client: ControlApiClient
    let isActive: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .top, spacing: 10) {
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(entry.name)
                            .font(.body.weight(.medium))
                        if isActive {
                            Image(systemName: "checkmark.circle.fill")
                                .foregroundStyle(RoseGlass.deepRose)
                                .help(t("Active model"))
                                .accessibilityLabel(t("Active model"))
                        }
                        if entry.isRecommended {
                            RosePillChip(text: t("Recommended"))
                        }
                        if entry.isCustom {
                            RosePillChip(text: t("Custom"), color: RoseGlass.cyan)
                        }
                        if entry.supportsTranslation {
                            badge(t("Translates"), color: .secondary)
                        }
                    }
                    if !entry.description.isEmpty {
                        Text(t(entry.description))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .lineLimit(2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }

                Spacer(minLength: 8)
                actions
            }

            HStack(spacing: 8) {
                badge(sizeText, color: .secondary)
                if !entry.supportedLanguages.isEmpty {
                    Text(languageSummary)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
                if entry.accuracyScore > 0 {
                    MetricBar(title: t("Accuracy"), value: entry.accuracyScore)
                }
                if entry.speedScore > 0 {
                    MetricBar(title: t("Speed"), value: entry.speedScore, color: RoseGlass.cyan)
                }
            }

            if let progress = model.downloadState(for: entry) {
                VStack(alignment: .leading, spacing: 3) {
                    ProgressView(value: Double(progress.progress), total: 1.0)
                        .progressViewStyle(.linear)
                    HStack {
                        Text(downloadStatusText(progress))
                        Spacer()
                        Text("\(Int((progress.progress * 100).rounded()))%")
                            .monospacedDigit()
                    }
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                }
            }
        }
        .padding(12)
        .modifier(RoseGlassCard())
        .listRowSeparator(.hidden)
        .listRowBackground(Color.clear)
    }

    @ViewBuilder
    private var actions: some View {
        let progress = model.downloadState(for: entry)
        if progress != nil || entry.isDownloading {
            Button(t("Cancel Download")) {
                Task { await model.cancelModelDownload(entry, client: client) }
            }
            .controlSize(.small)
        } else if entry.isDownloaded {
            HStack(spacing: 6) {
                if !isActive {
                    Button(t("Select")) {
                        Task { await model.selectModel(entry, client: client) }
                    }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
                }
                Button(t("Delete"), role: .destructive) {
                    Task { await model.deleteModel(entry, client: client) }
                }
                .controlSize(.small)
            }
        } else {
            Button(t("Download")) {
                Task { await model.downloadModel(entry, client: client) }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
        }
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
