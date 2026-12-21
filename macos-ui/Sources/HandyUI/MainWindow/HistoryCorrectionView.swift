import AppKit
import SwiftUI

struct HistoryCorrectionView: View {
    @Environment(\.strings) private var t
    @Environment(\.dismiss) private var dismiss
    @ViewState private var records: [HistoryLearnedCorrection] = []
    @ViewState private var mistaken = ""
    @ViewState private var corrected = ""
    @ViewState private var project: String?
    @ViewState private var chosenProject: String?
    @ViewState private var target: HistoryLearningTarget = .replacement
    @ViewState private var busy = false
    @ViewState private var error: String?

    let entry: HistoryEntry
    let model: MainWindowModel
    let client: ControlApiClient

    private var canLearn: Bool {
        entry.canLearnCorrection(ramOnly: model.settings?.privacyModeRamOnly == true)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(t("Correct Transcription")).font(.title2.weight(.semibold))
            Text(t("Select the mistaken text in the transcript.")).foregroundStyle(.secondary)
            HistorySelectableTranscript(text: entry.displayText) { mistaken = $0 }
                .accessibilityLabel(t("Transcript"))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(.quaternary))
                .frame(height: 124)

            LabeledContent(t("Selected text")) {
                Text(mistaken.isEmpty ? t("Select text above") : mistaken)
                    .lineLimit(3)
                    .foregroundStyle(mistaken.isEmpty ? .secondary : .primary)
            }
            TextField(t("Correction"), text: $corrected)
            Picker(t("Learn as"), selection: $target) {
                ForEach(HistoryLearningTarget.allCases) { Text(t($0.title)).tag($0) }
            }
            HStack {
                Picker(t("Vocabulary scope"), selection: $project) {
                    Text(t("All Dictation")).tag(nil as String?)
                    ForEach(projects, id: \.self) { path in
                        Text(path).tag(Optional(path))
                    }
                }
                Button(t("Choose Repository…")) {
                    guard let path = chooseHistoryRepository(t) else { return }
                    chosenProject = path
                    project = path
                }
            }
            if project != nil {
                Text(t("Project vocabulary applies when the focused document is inside this repository."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            if !suggestions.isEmpty {
                Menu(t("Recurring Corrections")) {
                    ForEach(suggestions) { suggestion in
                        Button("\(suggestion.mistaken) → \(suggestion.corrected) (\(suggestion.count))") {
                            mistaken = suggestion.mistaken
                            corrected = suggestion.corrected
                        }
                    }
                }
            }
            if let error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            if !canLearn {
                Text(t("Corrections cannot be learned from History in RAM-only mode."))
                    .foregroundStyle(.secondary)
            }
            HStack {
                Spacer()
                Button(t("Cancel")) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                    .disabled(busy)
                Button(t("Confirm Correction")) { confirm() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canLearn || busy || !valid(mistaken) || !valid(corrected) || trimmed(mistaken) == trimmed(corrected))
            }
        }
        .padding(20)
        .frame(width: 565)
        .interactiveDismissDisabled(busy)
        .task {
            do { records = try await client.historyLearnedCorrections() }
            catch { self.error = t(MainWindowModel.errorMessage(error)) }
        }
    }

    private var projects: [String] {
        Set(records.compactMap(\.project) + [chosenProject].compactMap { $0 }).sorted()
    }

    private var suggestions: [HistoryCorrectionSuggestion] {
        HistoryCorrectionSuggestion.matching(records, entry: entry, project: project)
    }

    private func trimmed(_ text: String) -> String {
        text.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private func valid(_ text: String) -> Bool {
        let value = trimmed(text)
        return !value.isEmpty && value.unicodeScalars.count <= 256 &&
            value.rangeOfCharacter(from: .controlCharacters) == nil
    }

    private func confirm() {
        guard canLearn else { return }
        busy = true
        error = nil
        let request = (trimmed(mistaken), trimmed(corrected), target, project)
        Task {
            defer { busy = false }
            do {
                _ = try await client.learnHistoryCorrection(
                    entryID: entry.id, mistaken: request.0, corrected: request.1, target: request.2, project: request.3
                )
                dismiss()
            } catch {
                self.error = t(MainWindowModel.errorMessage(error))
            }
        }
    }
}

struct HistoryLearningReviewView: View {
    @Environment(\.strings) private var t
    @Environment(\.dismiss) private var dismiss
    @ViewState private var records: [HistoryLearnedCorrection] = []
    @ViewState private var preview: HistoryRepositoryVocabulary?
    @ViewState private var selected: Set<String> = []
    @ViewState private var busy = true
    @ViewState private var error: String?

    let client: ControlApiClient

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(t("Learned Corrections")).font(.title2.weight(.semibold))
            if let preview {
                Text(preview.project).font(.caption).textSelection(.enabled)
                Text(t("Review the terms before importing them into this repository’s vocabulary."))
                    .foregroundStyle(.secondary)
                if preview.words.isEmpty {
                    Text(t("No vocabulary terms found.")).foregroundStyle(.secondary)
                }
                List(preview.words, id: \.self) { word in
                    Toggle(word, isOn: Binding(
                        get: { selected.contains(word) },
                        set: { enabled in
                            if enabled { selected.insert(word) }
                            else { selected.remove(word) }
                        }
                    ))
                }
                HStack {
                    Button(t("Back")) { self.preview = nil; error = nil }.disabled(busy)
                    Spacer()
                    Button(t("Import Selected Terms")) {
                        let words = preview.words.filter { selected.contains($0) }
                        perform {
                            records = try await client.importHistoryVocabulary(project: preview.project, words: words)
                            self.preview = nil
                        }
                    }
                    .disabled(selected.isEmpty || busy)
                }
            } else {
                if records.isEmpty && !busy {
                    Text(t("No learned corrections yet.")).foregroundStyle(.secondary)
                }
                List(Array(records.reversed())) { item in
                    HStack {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(item.mistaken.map { "\($0) → \(item.corrected)" } ?? item.corrected)
                                .textSelection(.enabled)
                            Text(t(item.target.title)).font(.caption).foregroundStyle(.secondary)
                            Text(item.project ?? t("All Dictation")).font(.caption).foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button(t("Undo")) {
                            perform { records = try await client.undoHistoryCorrection(item.id) }
                        }
                        .disabled(busy)
                    }
                }
                HStack {
                    Button(t("Import Repository Vocabulary…")) {
                        guard let path = chooseHistoryRepository(t) else { return }
                        perform {
                            preview = try await client.scanHistoryRepository(path)
                            selected = []
                        }
                    }
                    .disabled(busy)
                    Spacer()
                    Button(t("Done")) { dismiss() }.keyboardShortcut(.cancelAction)
                }
            }
            if busy { ProgressView().controlSize(.small) }
            if let error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
        }
        .padding(20)
        .frame(width: 565, height: 430)
        .task {
            defer { busy = false }
            do { records = try await client.historyLearnedCorrections() }
            catch { self.error = t(MainWindowModel.errorMessage(error)) }
        }
    }

    private func perform(_ operation: @escaping @MainActor () async throws -> Void) {
        busy = true
        error = nil
        Task {
            defer { busy = false }
            do { try await operation() }
            catch { self.error = t(MainWindowModel.errorMessage(error)) }
        }
    }
}

@MainActor
private func chooseHistoryRepository(_ t: L10n) -> String? {
    let panel = NSOpenPanel()
    panel.title = t("Choose Repository")
    panel.canChooseDirectories = true
    panel.canChooseFiles = false
    panel.allowsMultipleSelection = false
    return panel.runModal() == .OK ? panel.url?.resolvingSymlinksInPath().path : nil
}

private struct HistorySelectableTranscript: NSViewRepresentable {
    let text: String
    let onSelection: (String) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(onSelection) }

    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        guard let view = scroll.documentView as? NSTextView else { return scroll }
        view.isEditable = false
        view.isRichText = false
        view.font = .preferredFont(forTextStyle: .body)
        view.textContainerInset = NSSize(width: 5, height: 8)
        view.string = text
        view.delegate = context.coordinator
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        context.coordinator.onSelection = onSelection
        guard let view = scroll.documentView as? NSTextView, view.string != text else { return }
        view.string = text
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        var onSelection: (String) -> Void

        init(_ onSelection: @escaping (String) -> Void) { self.onSelection = onSelection }

        func textViewDidChangeSelection(_ notification: Notification) {
            guard let view = notification.object as? NSTextView,
                  let range = Range(view.selectedRange(), in: view.string) else { return }
            onSelection(String(view.string[range]))
        }
    }
}
