import SwiftUI

struct HistoryModelComparisonView: View {
    @Environment(\.strings) private var t
    @Environment(\.dismiss) private var dismiss
    @ViewState private var models: [ModelInfo] = []
    @ViewState private var selected: Set<String> = []
    @ViewState private var language = "auto"
    @ViewState private var runLanguage = "auto"
    @ViewState private var reference = ""
    @ViewState private var results: [String: HistoryModelResult] = [:]
    @ViewState private var failures: [String: String] = [:]
    @ViewState private var scores: [String: Double] = [:]
    @ViewState private var scoredReference: String?
    @ViewState private var showing: [ModelInfo] = []
    @ViewState private var currentModel: String?
    @ViewState private var runTask: Task<Void, Never>?
    @ViewState private var loading = true
    @ViewState private var scoring = false
    @ViewState private var cancelled = false
    @ViewState private var error: String?

    let entry: HistoryEntry
    let client: ControlApiClient

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(t("Compare Local Models")).font(.title2.weight(.semibold))
            if loading {
                ProgressView().controlSize(.small)
            } else if models.count < 2 && error == nil {
                Text(t("Install at least two local speech models to compare them."))
                    .foregroundStyle(.secondary)
            }
            HStack(alignment: .top, spacing: 16) {
                VStack(alignment: .leading, spacing: 8) {
                    Picker(t("Language"), selection: $language) {
                        Text(t("Automatic")).tag("auto")
                        ForEach(languages, id: \.self) { code in
                            Text(t.locale.localizedString(forIdentifier: code) ?? code).tag(code)
                        }
                    }
                    .disabled(loading || runTask != nil)
                    ScrollView {
                        VStack(alignment: .leading, spacing: 6) {
                            ForEach(models) { model in
                                Toggle(isOn: Binding(
                                    get: { selected.contains(model.id) },
                                    set: { enabled in
                                        if enabled { selected.insert(model.id) }
                                        else { selected.remove(model.id) }
                                    }
                                )) {
                                    Text(model.name)
                                    if !HistoryModelComparison.supports(model, language: language) {
                                        Text(t("Language unsupported")).font(.caption).foregroundStyle(.secondary)
                                    }
                                }
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .disabled(runTask != nil)
                }
                .frame(maxWidth: .infinity)
                VStack(alignment: .leading, spacing: 6) {
                    Text(t("Reference Transcript (Optional)")).font(.callout)
                    TextEditor(text: $reference)
                        .font(.body)
                        .accessibilityLabel(t("Reference Transcript (Optional)"))
                        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(.quaternary))
                    Button(t("Score Reference")) { Task { await score() } }
                        .disabled(runTask != nil || scoring || results.isEmpty || reference == scoredReference ||
                                  reference.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
                .frame(maxWidth: .infinity)
            }
            .frame(height: 132)

            if let recommendation {
                Text(t("Recommended for This Recording") + " · " + recommendation.name)
                    .font(.headline)
                Text(scoredReference == reference && !scores.isEmpty
                     ? t("Based on language support, word error rate, and inference time.")
                     : t("Based on language support, catalog accuracy, and inference time."))
                    .font(.caption).foregroundStyle(.secondary)
            }
            if let error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            if cancelled { Text(t("Comparison cancelled.")).foregroundStyle(.secondary) }

            if !showing.isEmpty {
                ScrollView(.horizontal) {
                    HStack(alignment: .top, spacing: 10) {
                        ForEach(showing) { model in
                            resultCard(model)
                                .frame(width: 292)
                        }
                    }
                }
                .frame(maxHeight: .infinity)
            } else {
                Spacer(minLength: 0)
            }

            HStack {
                Spacer()
                Button(t("Done")) { dismiss() }.keyboardShortcut(.cancelAction)
                if let runTask {
                    Button(t("Cancel Comparison")) { runTask.cancel() }
                } else {
                    Button(t("Run Comparison")) { start() }
                        .keyboardShortcut(.defaultAction)
                        .disabled(loading || scoring || selected.count < 2)
                }
            }
        }
        .padding(20)
        .frame(width: 670, height: 544)
        .task { await loadModels() }
        .onDisappear { runTask?.cancel() }
    }

    private var languages: [String] {
        Set(models.flatMap(\.supportedLanguages) + [entry.language].compactMap { $0 })
            .filter { !$0.isEmpty && $0 != "auto" }
            .sorted()
    }

    private var recommendation: ModelInfo? {
        guard runTask == nil, !cancelled else { return nil }
        let runs = showing.compactMap { model -> (ModelInfo, HistoryModelResult, Double?)? in
            guard let result = results[model.id] else { return nil }
            return (model, result, scoredReference == reference ? scores[model.id] : nil)
        }
        guard runs.count >= 2 else { return nil }
        return HistoryModelComparison.ordered(runs, language: runLanguage).first
    }

    private func resultCard(_ model: ModelInfo) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(model.name).font(.headline)
            if let result = results[model.id] {
                metric(t("Model Load"), "\(result.loadMilliseconds.formatted(.number.locale(t.locale))) \(t("ms"))")
                metric(t("Inference"), "\(result.inferenceMilliseconds.formatted(.number.locale(t.locale))) \(t("ms"))")
                if let rtf = result.realTimeFactor {
                    metric(t("Real-Time Factor"), rtf.formatted(.number.precision(.fractionLength(3)).locale(t.locale)))
                }
                if scoredReference == reference, let wer = scores[model.id] {
                    metric(t("Word Error Rate"), wer.formatted(.percent.precision(.fractionLength(1)).locale(t.locale)))
                }
                Divider()
                ScrollView {
                    Text(result.text.isEmpty ? t("No transcription") : result.text)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .textSelection(.enabled)
                }
            } else if let failure = failures[model.id] {
                Text(failure).foregroundStyle(.red).textSelection(.enabled)
            } else if currentModel == model.id {
                ProgressView(t("Transcribing…")).controlSize(.small)
            } else {
                Text(cancelled ? t("Cancelled") : t("Waiting…")).foregroundStyle(.secondary)
            }
            Spacer(minLength: 0)
        }
        .padding(12)
        .frame(maxHeight: .infinity, alignment: .topLeading)
        .modifier(RoseGlassCard(tint: RoseGlass.rose, strength: 0, highlighted: recommendation?.id == model.id))
    }

    private func metric(_ label: String, _ value: String) -> some View {
        LabeledContent(label, value: value)
            .font(.caption.monospacedDigit())
    }

    private func loadModels() async {
        defer { loading = false }
        do {
            models = try await client.getModels().filter { $0.isDownloaded && !$0.isDownloading }
            language = entry.language.flatMap { $0.isEmpty ? nil : $0 } ?? "auto"
            selected = Set(models.filter { HistoryModelComparison.supports($0, language: language) }.prefix(2).map(\.id))
        } catch {
            self.error = message(error)
        }
    }

    private func start() {
        let picks = models.filter { selected.contains($0.id) }
        guard picks.count >= 2 else { return }
        showing = picks
        error = nil
        cancelled = false
        results = [:]
        failures = [:]
        scores = [:]
        scoredReference = nil
        let language = language
        runLanguage = language
        runTask = Task {
            defer {
                currentModel = nil
                runTask = nil
            }
            do {
                let engine = try HistoryModelComparison.bundledEngine()
                let recording = try await client.historyAudioPath(id: entry.id).path
                for model in picks {
                    try Task.checkCancellation()
                    currentModel = model.id
                    do {
                        results[model.id] = try await HistoryModelComparison.run(
                            engine: engine, recording: recording, model: model.id, language: language
                        )
                    } catch is CancellationError {
                        throw CancellationError()
                    } catch {
                        failures[model.id] = message(error)
                    }
                }
                if !reference.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    await score()
                    try Task.checkCancellation()
                }
            } catch is CancellationError {
                cancelled = true
            } catch {
                if Task.isCancelled { cancelled = true }
                else {
                    self.error = message(error)
                    showing = []
                }
            }
        }
    }

    private func score() async {
        scoring = true
        defer { scoring = false }
        let (reference, results, language) = (reference, results, runLanguage)
        let measured = await Task.detached {
            results.compactMapValues {
                HistoryModelComparison.wordErrorRate(reference: reference, hypothesis: $0.text, language: language)
            }
        }.value
        guard !Task.isCancelled, reference == self.reference else { return }
        scores = measured
        scoredReference = reference
        if scores.isEmpty { error = t("No word error rate could be calculated for this reference.") }
        else { error = nil }
    }

    private func message(_ error: Error) -> String {
        switch error {
        case HistoryComparisonError.engineMissing: t("The bundled transcription engine is unavailable.")
        case HistoryComparisonError.invalidResult: t("The model returned an invalid comparison result.")
        case HistoryComparisonError.failed(let detail):
            detail.isEmpty ? t("Local transcription failed.") : t("Local transcription failed.") + " " + detail
        default: t(MainWindowModel.errorMessage(error))
        }
    }
}
