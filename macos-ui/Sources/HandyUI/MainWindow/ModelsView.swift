import SwiftUI

struct ModelsView: View {
    @Bindable var model: MainWindowModel
    let client: ControlApiClient

    var body: some View {
        VStack(spacing: 0) {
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
                            Text("Downloaded")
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
                            Text("Available")
                                .font(.subheadline.weight(.semibold))
                        }
                    }
                }
                .listStyle(.inset)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var header: some View {
        VStack(spacing: 8) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(.secondary)
                TextField("Search models", text: $model.modelsQuery)
                    .textFieldStyle(.plain)
                if !model.modelsQuery.isEmpty {
                    Button {
                        model.modelsQuery = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(.secondary)
                    }
                    .buttonStyle(.plain)
                    .help("Clear search")
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(Color.primary.opacity(0.06))
            )

            HStack(spacing: 8) {
                Picker("Filter", selection: $model.modelsFilter) {
                    ForEach(ModelsFilter.allCases) { filter in
                        Text(filter.title).tag(filter)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .frame(maxWidth: 300)

                Spacer(minLength: 8)

                Button {
                    Task { await model.rescanModels(client: client) }
                } label: {
                    HStack(spacing: 4) {
                        if model.isRescanningModels {
                            ProgressView()
                                .controlSize(.mini)
                        }
                        Text("Rescan Local Models")
                    }
                }
                .controlSize(.small)
                .disabled(model.isRescanningModels)
                .help("Rescan local models")

                Button("Unload") {
                    Task { await model.unloadModel(client: client) }
                }
                .controlSize(.small)
                .disabled(model.isUnloadingModel)
                .help("Unload the active model from memory")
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
            Text(model.models.isEmpty ? "No Models Available" : "No Matching Models")
                .font(.headline)
            Text(
                model.models.isEmpty
                    ? "Models appear once Handy connects."
                    : "Try a different search or filter."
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
                                .foregroundStyle(Color.accentColor)
                                .help("Active model")
                                .accessibilityLabel("Active model")
                        }
                        if entry.isRecommended {
                            badge("Recommended", color: .accentColor)
                        }
                        if entry.isCustom {
                            badge("Custom", color: .secondary)
                        }
                        if entry.supportsTranslation {
                            badge("Translates", color: .secondary)
                        }
                    }
                    if !entry.description.isEmpty {
                        Text(entry.description)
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
                if entry.accuracyScore > 0 || entry.speedScore > 0 {
                    scoreBadge("Accuracy", value: entry.accuracyScore, systemImage: "target")
                    scoreBadge("Speed", value: entry.speedScore, systemImage: "bolt.fill")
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
        .padding(.vertical, 6)
    }

    @ViewBuilder
    private var actions: some View {
        let progress = model.downloadState(for: entry)
        if progress != nil || entry.isDownloading {
            Button("Cancel Download") {
                Task { await model.cancelModelDownload(entry, client: client) }
            }
            .controlSize(.small)
        } else if entry.isDownloaded {
            HStack(spacing: 6) {
                if !isActive {
                    Button("Select") {
                        Task { await model.selectModel(entry, client: client) }
                    }
                    .controlSize(.small)
                }
                Button("Delete", role: .destructive) {
                    Task { await model.deleteModel(entry, client: client) }
                }
                .controlSize(.small)
            }
        } else {
            Button("Download") {
                Task { await model.downloadModel(entry, client: client) }
            }
            .controlSize(.small)
        }
    }

    private var sizeText: String {
        guard entry.sizeMb > 0 else { return "—" }
        let bytes = Int64(entry.sizeMb) * 1_000_000
        let formatter = ByteCountFormatter()
        formatter.countStyle = .file
        formatter.allowedUnits = [.useMB, .useGB]
        formatter.includesUnit = true
        formatter.isAdaptive = true
        return formatter.string(fromByteCount: bytes)
    }

    private var languageSummary: String {
        let names = entry.supportedLanguages.prefix(3).map { code -> String in
            let name = Locale.current.localizedString(forLanguageCode: code) ?? code.uppercased()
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
            return progress.progress > 0 ? "Downloading…" : "Starting download…"
        }
        return progress.status.replacingOccurrences(of: "_", with: " ").capitalized
    }

    private func scoreBadge(_ title: String, value: Float, systemImage: String) -> some View {
        let percent = value > 1 ? Int(value.rounded()) : Int((value * 100).rounded())
        return HStack(spacing: 3) {
            Image(systemName: systemImage)
                .font(.system(size: 8, weight: .semibold))
            Text("\(title) \(percent)%")
        }
        .font(.caption2.weight(.medium))
        .foregroundStyle(.secondary)
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(Capsule().fill(Color.primary.opacity(0.07)))
        .help("\(title) score")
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
