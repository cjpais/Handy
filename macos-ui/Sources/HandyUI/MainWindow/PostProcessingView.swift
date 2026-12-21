import SwiftUI

/// Local state for the Post-Processing section. Kept off SwiftUI `@State`
/// macros so Command Line Tools builds keep working.
@MainActor
@Observable
final class PostProcessingState {
    var settings: ExtendedSettings?
    var prompts: [LLMPrompt] = []
    var selectedPromptId: String?
    var editorStatus: NativeEditorStatus?
    var lastError: String?
    private var settingsSequence: UInt64 = 0

    // Provider drafts (never populated with the plaintext API key)
    var draftProviderId: String?
    var baseURLDraft = ""
    var modelDraft = ""
    var apiKeyDraft = ""
    var compatPortDraft = ""

    // Prompt editor sheet
    var promptSheetPresented = false
    var editingPromptId: String?
    var promptNameDraft = ""
    var promptTextDraft = ""
    var promptSheetError: String?

    var selectedProviderId: String {
        settings?.postProcessProviderId ?? ""
    }

    var selectedProvider: PostProcessProviderInfo? {
        guard let settings else { return nil }
        return settings.postProcessProviders.first { $0.id == settings.postProcessProviderId }
    }

    /// True when the server reports a redacted non-empty key for this provider.
    var isAPIKeyConfigured: Bool {
        guard let settings, !settings.postProcessProviderId.isEmpty else { return false }
        let value = settings.postProcessApiKeys[settings.postProcessProviderId] ?? ""
        return !value.isEmpty
    }

    // MARK: - Loading

    func refresh(client: ControlApiClient) async {
        settingsSequence &+= 1
        let sequence = settingsSequence
        do {
            async let settingsRequest = client.getExtendedSettings()
            async let promptsRequest = client.getPrompts()
            async let editorRequest = client.getEditorStatus()
            let (loadedSettings, loadedPrompts, loadedEditor) = try await (settingsRequest, promptsRequest, editorRequest)
            guard sequence == settingsSequence else { return }
            settings = loadedSettings
            prompts = loadedPrompts.prompts
            selectedPromptId = loadedPrompts.selectedPromptId
            editorStatus = loadedEditor
            syncDrafts(for: loadedSettings, force: true)
            lastError = nil
        } catch {
            guard sequence == settingsSequence else { return }
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func refreshEditorStatus(client: ControlApiClient) async {
        do {
            editorStatus = try await client.getEditorStatus()
        } catch {
            // Keep the last known badge state while polling; explicit actions
            // surface errors through `apply`.
        }
    }

    private func syncDrafts(for settings: ExtendedSettings, force: Bool) {
        let providerId = settings.postProcessProviderId
        if force || draftProviderId != providerId {
            draftProviderId = providerId
            if let provider = settings.postProcessProviders.first(where: { $0.id == providerId }) {
                baseURLDraft = provider.baseUrl
            } else {
                baseURLDraft = ""
            }
            modelDraft = settings.postProcessModels[providerId] ?? ""
            apiKeyDraft = ""
            compatPortDraft = String(settings.nativeEditorCompatPort)
        }
    }

    @discardableResult
    private func apply(_ fields: [String: JSONValue], client: ControlApiClient) async -> ExtendedSettings? {
        settingsSequence &+= 1
        let sequence = settingsSequence
        do {
            let updated = try await client.patchExtendedSettings(JSONSettingsPatch(fields))
            guard sequence == settingsSequence else { return settings }
            settings = updated
            lastError = nil
            return updated
        } catch {
            guard sequence == settingsSequence else { return nil }
            lastError = MainWindowModel.errorMessage(error)
            return nil
        }
    }

    // MARK: - Post-processing provider

    func setPostProcessEnabled(_ enabled: Bool, client: ControlApiClient) async {
        _ = await apply(["post_process_enabled": .bool(enabled)], client: client)
    }

    func selectProvider(_ id: String, client: ControlApiClient) async {
        guard let updated = await apply(["post_process_provider_id": .string(id)], client: client) else { return }
        syncDrafts(for: updated, force: true)
    }

    func saveBaseURL(client: ControlApiClient) async {
        guard let settings,
              let index = settings.postProcessProviders.firstIndex(where: { $0.id == settings.postProcessProviderId })
        else { return }
        guard settings.postProcessProviders[index].allowBaseUrlEdit else { return }
        let trimmed = baseURLDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            lastError = "Base URL cannot be empty."
            return
        }
        var providers = settings.postProcessProviders
        providers[index].baseUrl = trimmed
        let providersValue = JSONValue.array(providers.map(\.jsonValue))
        if let updated = await apply(["post_process_providers": providersValue], client: client) {
            baseURLDraft = updated.postProcessProviders.first { $0.id == updated.postProcessProviderId }?.baseUrl ?? trimmed
            if (updated.postProcessApiKeys[updated.postProcessProviderId] ?? "").isEmpty {
                apiKeyDraft = ""
            }
        }
    }

    func saveModel(client: ControlApiClient) async {
        let providerId = selectedProviderId
        guard !providerId.isEmpty else { return }
        let model = modelDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        _ = await apply(["post_process_models": .object([providerId: .string(model)])], client: client)
    }

    func saveAPIKey(client: ControlApiClient) async {
        let providerId = selectedProviderId
        let key = apiKeyDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !providerId.isEmpty, !key.isEmpty else { return }
        if await apply(["post_process_api_keys": .object([providerId: .string(key)])], client: client) != nil {
            apiKeyDraft = ""
        }
    }

    func clearAPIKey(client: ControlApiClient) async {
        let providerId = selectedProviderId
        guard !providerId.isEmpty else { return }
        if await apply(["post_process_api_keys": .object([providerId: .string("")])], client: client) != nil {
            apiKeyDraft = ""
        }
    }

    // MARK: - Prompts

    func selectPrompt(_ id: String, client: ControlApiClient) async {
        guard let prompt = prompts.first(where: { $0.id == id }) else { return }
        do {
            let saved = try await client.upsertPrompt(
                PromptUpsertRequest(id: prompt.id, name: prompt.name, prompt: prompt.prompt, select: true)
            )
            selectedPromptId = saved.id
            if var current = settings {
                current.postProcessSelectedPromptId = saved.id
                settings = current
            }
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func beginAddingPrompt() {
        editingPromptId = nil
        promptNameDraft = ""
        promptTextDraft = ""
        promptSheetError = nil
        promptSheetPresented = true
    }

    func beginEditingPrompt(_ prompt: LLMPrompt) {
        editingPromptId = prompt.id
        promptNameDraft = prompt.name
        promptTextDraft = prompt.prompt
        promptSheetError = nil
        promptSheetPresented = true
    }

    func savePrompt(client: ControlApiClient) async {
        let name = promptNameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        let body = promptTextDraft
        guard !name.isEmpty else {
            promptSheetError = "Name cannot be empty."
            return
        }
        guard !body.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            promptSheetError = "Prompt text cannot be empty."
            return
        }
        do {
            _ = try await client.upsertPrompt(
                PromptUpsertRequest(id: editingPromptId, name: name, prompt: body, select: nil)
            )
            let response = try await client.getPrompts()
            prompts = response.prompts
            selectedPromptId = response.selectedPromptId
            lastError = nil
            promptSheetError = nil
            promptSheetPresented = false
        } catch {
            promptSheetError = MainWindowModel.errorMessage(error)
        }
    }

    func deletePrompt(_ prompt: LLMPrompt, client: ControlApiClient) async {
        do {
            let response = try await client.deletePrompt(id: prompt.id)
            prompts = response.prompts
            selectedPromptId = response.selectedPromptId
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    // MARK: - Native Rust Editor

    func setNativeEditorEnabled(_ enabled: Bool, client: ControlApiClient) async {
        if await apply(["native_editor_enabled": .bool(enabled)], client: client) != nil {
            await refreshEditorStatus(client: client)
        }
    }

    func saveCompatPort(client: ControlApiClient) async {
        let trimmed = compatPortDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let port = Int(trimmed), (0...65535).contains(port) else {
            lastError = "Editor port must be a number between 0 and 65535."
            return
        }
        if let updated = await apply(["native_editor_compat_port": .int(port)], client: client) {
            compatPortDraft = String(updated.nativeEditorCompatPort)
            await refreshEditorStatus(client: client)
        }
    }
}

struct PostProcessingView: View {
    @Environment(\.strings) private var t
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    let dictationSettings: DictationSettingsState
    @ViewState private var state: PostProcessingState

    init(
        model: MainWindowModel,
        client: ControlApiClient,
        state: PostProcessingState = PostProcessingState(),
        dictationSettings: DictationSettingsState = DictationSettingsState()
    ) {
        self.model = model
        self.client = client
        self.dictationSettings = dictationSettings
        _state = State(initialValue: state)
    }

    var body: some View {
        VStack(spacing: 0) {
            if let error = state.lastError, !error.isEmpty {
                errorBanner(error)
                Divider()
            }
            RoseSettingsPage {
                postProcessingSection
                promptsSection
                DictationSettingsView(state: dictationSettings, client: client, section: .postProcessing)
                nativeEditorSection
            }

        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onDisappear { state.apiKeyDraft = "" }
        .sheet(isPresented: promptSheetBinding) {
            PromptEditorSheet(state: state, client: client)
        }
        .task(id: model.visibleSection) {
            await model.refreshSettingsPage(.postProcessing) {
                await state.refresh(client: client)
                return state.lastError == nil
            }
        }
    }

    // MARK: - Post-Processing

    private var postProcessingSection: some View {
        RoseSectionCard {
            RoseToggleRow(title: t("Enable Post-Processing"), isOn: postProcessEnabledBinding)

            RoseMenuPickerRow(t("Provider"), selection: providerBinding) {
                ForEach(state.settings?.postProcessProviders ?? []) { provider in
                    Text(t(provider.label)).tag(provider.id)
                }
            }

            RoseSettingRow(title: t("Base URL")) {
                HStack(spacing: 8) {
                    TextField(t("Base URL"), text: $state.baseURLDraft)
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                        .disabled(!(state.selectedProvider?.allowBaseUrlEdit ?? false))
                        .onSubmit { Task { await state.saveBaseURL(client: client) } }
                    if state.selectedProvider?.allowBaseUrlEdit == true {
                        Button(t("Save")) {
                            Task { await state.saveBaseURL(client: client) }
                        }
                        .controlSize(.small)
                        .disabled(state.baseURLDraft == state.selectedProvider?.baseUrl)
                    }
                }
            }

            RoseSettingRow(title: t("Model")) {
                HStack(spacing: 8) {
                    TextField(t("Model"), text: $state.modelDraft)
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                        .onSubmit { Task { await state.saveModel(client: client) } }
                    Button(t("Save")) {
                        Task { await state.saveModel(client: client) }
                    }
                    .controlSize(.small)
                    .disabled(state.modelDraft == currentModel)
                }
            }

            RoseSettingRow(title: t("API Key")) {
                HStack(spacing: 8) {
                    SecureField(state.isAPIKeyConfigured ? t("Enter a new key") : t("API key"), text: $state.apiKeyDraft)
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                        .onSubmit { Task { await state.saveAPIKey(client: client) } }
                    Button(t("Save Key")) {
                        Task { await state.saveAPIKey(client: client) }
                    }
                    .controlSize(.small)
                    .disabled(state.apiKeyDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    Button(t("Clear"), role: .destructive) {
                        Task { await state.clearAPIKey(client: client) }
                    }
                    .buttonStyle(RosePillButtonStyle(tone: .destructive))
                    .controlSize(.small)
                    .disabled(!state.isAPIKeyConfigured)
                }
            }

            HStack(spacing: 6) {
                Image(systemName: state.isAPIKeyConfigured ? "checkmark.seal.fill" : "exclamationmark.circle")
                    .foregroundStyle(state.isAPIKeyConfigured ? RoseGlass.moss : Color.secondary)
                Text(state.isAPIKeyConfigured ? t("API key configured (write-only)") : t("No API key saved"))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            if let settings = state.settings {
                if state.prompts.isEmpty {
                    Text(t("Prompts appear once Handy connects."))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                } else {
                    RoseMenuPickerRow(t("Active Prompt"), selection: selectedPromptBinding) {
                        ForEach(state.prompts) { prompt in
                            Text(prompt.name.isEmpty ? prompt.id : prompt.name).tag(prompt.id)
                        }
                    }
                    if let selected = settings.postProcessSelectedPromptId, !selected.isEmpty {
                        Text(t("Stored selection") + ": \(selected)")
                            .font(.caption2)
                            .foregroundStyle(.tertiary)
                    }
                }
            }
        } header: {
            Text(t("Post-Processing"))
        } footer: {
            Text(t("API keys are write-only: Handy never sends the saved secret back to the window. Built-in provider endpoints are fixed; the Custom provider lets you edit the base URL."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private var currentModel: String {
        let providerId = state.selectedProviderId
        return state.settings?.postProcessModels[providerId] ?? ""
    }

    private var postProcessEnabledBinding: Binding<Bool> {
        Binding(
            get: { state.settings?.postProcessEnabled ?? false },
            set: { value in
                Task {
                    await state.setPostProcessEnabled(value, client: client)
                    await model.refreshSettings(client: client)
                }
            }
        )
    }

    private var providerBinding: Binding<String> {
        Binding(
            get: { state.selectedProviderId },
            set: { id in
                guard !id.isEmpty else { return }
                Task {
                    await state.selectProvider(id, client: client)
                    await model.refreshSettings(client: client)
                }
            }
        )
    }

    private var selectedPromptBinding: Binding<String> {
        Binding(
            get: { state.selectedPromptId ?? state.prompts.first?.id ?? "" },
            set: { id in
                guard !id.isEmpty else { return }
                Task { await state.selectPrompt(id, client: client) }
            }
        )
    }

    // MARK: - Prompts

    private var promptsSection: some View {
        RoseSectionCard {
            if state.prompts.isEmpty {
                Text(t("No prompts loaded yet."))
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                ForEach(state.prompts) { prompt in
                    promptRow(prompt)
                }
            }
            Button {
                state.beginAddingPrompt()
            } label: {
                Label(t("Add Prompt"), systemImage: "plus")
            }
            .controlSize(.small)
        } header: {
            Text(t("Prompts"))
        } footer: {
            Text(t("The active prompt is sent to the provider when post-processing runs. At least one prompt must remain."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private func promptRow(_ prompt: LLMPrompt) -> some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(prompt.name.isEmpty ? t("Untitled Prompt") : prompt.name)
                        .font(.body.weight(.medium))
                    if state.selectedPromptId == prompt.id {
                        Text(t("Active"))
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(RoseGlass.deepRose)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Capsule().fill(RoseGlass.deepRose.opacity(0.16)))
                    }
                }
                Text(prompt.prompt)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 8)
            HStack(spacing: 6) {
                Button(t("Edit")) {
                    state.beginEditingPrompt(prompt)
                }
                .controlSize(.small)
                Button(t("Delete"), role: .destructive) {
                    Task { await state.deletePrompt(prompt, client: client) }
                }
                .controlSize(.small)
                .disabled(state.prompts.count <= 1)
            }
        }
        .padding(.vertical, 2)
    }

    private var promptSheetBinding: Binding<Bool> {
        Binding(
            get: { state.promptSheetPresented },
            set: { state.promptSheetPresented = $0 }
        )
    }

    // MARK: - Native Rust Editor

    private var nativeEditorSection: some View {
        RoseSectionCard {
            RoseToggleRow(title: t("Use Native Rust Editor"), isOn: nativeEditorEnabledBinding)

            RoseSettingRow(title: t("Compat Port")) {
                HStack(spacing: 8) {
                    TextField(t("Compat Port"), text: $state.compatPortDraft, prompt: Text("0–65535"))
                        .modifier(RoseTextFieldStyle())
                        .frame(width: 86)
                        .monospacedDigit()
                        .onSubmit { Task { await state.saveCompatPort(client: client) } }
                    Button(t("Apply")) {
                        Task { await state.saveCompatPort(client: client) }
                    }
                    .controlSize(.small)
                    .disabled(state.compatPortDraft == String(state.settings?.nativeEditorCompatPort ?? -1))
                }
            }

            editorStatusRow
        } header: {
            Text(t("Native Rust Editor"))
        } footer: {
            Text(t("Uses the in-process Rust editor instead of the legacy Python LocalEditor. The compatibility listener binds to loopback on this port; set 0 to disable it."))
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private var nativeEditorEnabledBinding: Binding<Bool> {
        Binding(
            get: { state.settings?.nativeEditorEnabled ?? false },
            set: { value in
                Task {
                    await state.setNativeEditorEnabled(value, client: client)
                    await model.refreshSettings(client: client)
                }
            }
        )
    }

    private var editorStatusText: String {
        guard let status = state.editorStatus else { return t("Checking…") }
        return status.serviceRunning ? t("Running on") + " \(status.displayPort)" : t(status.badgeText)
    }

    private var editorStatusRow: some View {
        HStack(alignment: .top, spacing: 10) {
            Circle()
                .fill(editorBadgeColor)
                .frame(width: 9, height: 9)
                .padding(.top, 4)
            VStack(alignment: .leading, spacing: 5) {
                HStack(spacing: 8) {
                    Text(editorStatusText)
                        .font(.callout.weight(.semibold))
                    if let status = state.editorStatus {
                        Text(status.compatRunning ? t("Compat") + " :\(status.compatPort)" : t("Compat off"))
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                    }
                }
                if let editor = state.editorStatus?.editor {
                    HStack(spacing: 6) {
                        if let backend = editor.promptBackend, !backend.isEmpty {
                            statusBadge(t("Backend") + ": \(backend)")
                        }
                        if let post = editor.postProcessBackend, !post.isEmpty, post != editor.promptBackend {
                            statusBadge(t("Post") + ": \(post)")
                        }
                        if let model = editor.opencodeModel, !model.isEmpty {
                            statusBadge("OpenCode: \(model)")
                        }
                    }
                } else if let status = state.editorStatus, status.nativeEditorEnabled, !status.serviceRunning {
                    Text(t("Native editor is enabled, waiting for the service to report ready."))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 8)
            Button(t("Refresh")) {
                Task { await state.refreshEditorStatus(client: client) }
            }
            .controlSize(.small)
        }
        .padding(.vertical, 2)
    }

    private var editorBadgeColor: Color {
        guard let status = state.editorStatus else { return .secondary }
        if status.serviceRunning { return .green }
        if status.nativeEditorEnabled { return .orange }
        return .secondary
    }

    private func statusBadge(_ text: String) -> some View {
        Text(text)
            .font(.caption2.monospaced())
            .foregroundStyle(.secondary)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(Capsule().fill(Color.primary.opacity(0.07)))
    }

    private func errorBanner(_ error: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(RoseGlass.amber)
            Text(t(error))
                .font(.callout)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            Button(t("Dismiss")) {
                state.lastError = nil
            }
            .buttonStyle(.plain)
            .font(.caption)
            .foregroundStyle(.secondary)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoseGlass.amber.opacity(0.10))
    }
}

private struct PromptEditorSheet: View {
    @Environment(\.strings) private var t
    @Bindable var state: PostProcessingState
    let client: ControlApiClient

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(state.editingPromptId == nil ? t("Add Prompt") : t("Edit Prompt"))
                .font(.headline)
            RoseSettingRow(title: t("Name")) {
                TextField(t("Prompt name"), text: $state.promptNameDraft)
                    .modifier(RoseTextFieldStyle())
                    .frame(maxWidth: 220)
            }
            VStack(alignment: .leading, spacing: 6) {
                Text(t("Prompt"))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                TextEditor(text: $state.promptTextDraft)
                    .font(.callout)
                    .frame(minHeight: 180)
                    .scrollContentBackground(.hidden)
                    .modifier(RoseTextFieldStyle())
                    .accessibilityLabel(t("Prompt"))
            }
            if let error = state.promptSheetError, !error.isEmpty {
                Text(t(error))
                    .font(.caption)
                    .foregroundStyle(RoseGlass.amber)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Spacer()
                Button(t("Cancel")) {
                    state.promptSheetPresented = false
                }
                .keyboardShortcut(.cancelAction)
                Button(t("Save")) {
                    Task { await state.savePrompt(client: client) }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(
                    state.promptNameDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        || state.promptTextDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }
        }
        .buttonStyle(RosePillButtonStyle())
        .padding(22)
        .frame(width: 460, height: 420)
    }
}
