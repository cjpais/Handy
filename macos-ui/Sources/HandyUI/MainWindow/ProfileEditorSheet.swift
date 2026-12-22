import SwiftUI

struct ProfileEditorSheet: View {
    @Environment(\.strings) private var t
    @Bindable var state: AutomationState
    let client: ControlApiClient

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(t(state.editingProfile ? "Edit Profile" : "Add App Profile"))
                .font(.headline)
            RoseSettingsPage {
                RoseSectionCard(t("App Match")) {
                    textRow("Name", $state.profileDraft.name)
                    textRow("Bundle IDs (comma separated)", $state.profileBundleIdsDraft)
                    textRow("App Name Patterns (comma separated)", $state.profileAppPatternsDraft)
                }
                RoseSectionCard(t("Dictation")) {
                    RoseMenuPickerRow(t("Transcription Model"), selection: $state.profileDraft.selectedModel) {
                        Text(t("Use Global")).tag(String?.none)
                        ForEach(state.installedModels) { model in Text(model.name).tag(Optional(model.id)) }
                        if let id = state.profileDraft.selectedModel, !state.installedModels.contains(where: { $0.id == id }) {
                            Text(id).tag(Optional(id))
                        }
                    }
                    textRow("Language Code (e.g. en, ru, auto)", textBinding($state.profileDraft.selectedLanguage))
                    textRow("Profile Vocabulary (comma separated)", $state.profileWordsDraft)
                    overrideRow("Auto-Submit", $state.profileDraft.autoSubmit)
                    overrideRow("Voice Commands", $state.profileDraft.voiceCommandsEnabled)
                }
                RoseSectionCard(t("Post-Processing")) {
                    overrideRow("Post-Processing Override", $state.profileDraft.postProcessEnabled)
                    RoseMenuPickerRow(t("LLM Provider"), selection: $state.profileDraft.postProcessProviderId) {
                        Text(t("Use Global")).tag(String?.none)
                        ForEach(state.providers, id: \.id) { provider in Text(provider.label).tag(Optional(provider.id)) }
                        if let id = state.profileDraft.postProcessProviderId, !state.providers.contains(where: { $0.id == id }) {
                            Text(id).tag(Optional(id))
                        }
                    }
                    RoseMenuPickerRow(t("Prompt Override"), selection: $state.profileDraft.postProcessPromptId) {
                        Text(t("Use Global")).tag(String?.none)
                        ForEach(state.prompts) { prompt in Text(prompt.name).tag(Optional(prompt.id)) }
                        if let id = state.profileDraft.postProcessPromptId, !state.prompts.contains(where: { $0.id == id }) {
                            Text(id).tag(Optional(id))
                        }
                    }
                    RoseSettingRow(title: t("Formatting Instructions")) {
                        TextField(t("Formatting Instructions"), text: textBinding($state.profileDraft.formattingPrompt), axis: .vertical)
                            .lineLimit(2...5)
                            .modifier(RoseTextFieldStyle())
                            .frame(maxWidth: 250)
                    }
                }
                RoseSectionCard(t("Privacy")) {
                    privacyRow("Keep history in memory only", $state.profileDraft.privacyModeRamOnly, restrictiveValue: true)
                    privacyRow("Redact secrets before sending to LLM", $state.profileDraft.redactSecretsBeforeLlm, restrictiveValue: true)
                    privacyRow("Exclude app and window context", $state.profileDraft.contextAwarePostProcessing, restrictiveValue: false)
                    privacyRow("Exclude recent dictation context", $state.profileDraft.includeRecentHistoryContext, restrictiveValue: false)
                }
            }
            .frame(minHeight: 400, idealHeight: 520)
            if let error = state.profileSheetError {
                Text(t(error))
                    .font(.caption)
                    .foregroundStyle(RoseGlass.amber)
            }
            HStack {
                Spacer()
                Button(t("Cancel")) { state.profileSheetPresented = false }
                    .keyboardShortcut(.cancelAction)
                    .disabled(state.savingProfile)
                Button(t(state.editingProfile ? "Save" : "Add Profile")) {
                    Task { await state.saveProfileDraft(client: client) }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(state.savingProfile || state.profileDraft.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .buttonStyle(RosePillButtonStyle())
        .padding(20)
        .frame(width: 580)
    }

    private func textRow(_ title: String, _ binding: Binding<String>) -> some View {
        RoseSettingRow(title: t(title)) {
            TextField(t(title), text: binding)
                .modifier(RoseTextFieldStyle())
                .frame(maxWidth: 250)
        }
    }

    private func textBinding(_ binding: Binding<String?>) -> Binding<String> {
        Binding(
            get: { binding.wrappedValue ?? "" },
            set: { binding.wrappedValue = $0.isEmpty ? nil : $0 }
        )
    }

    private func overrideRow(_ title: String, _ binding: Binding<Bool?>) -> some View {
        RoseMenuPickerRow(t(title), selection: binding) {
            Text(t("Use Global")).tag(Bool?.none)
            Text(t("Always On")).tag(Optional(true))
            Text(t("Always Off")).tag(Optional(false))
        }
    }

    private func privacyRow(_ title: String, _ binding: Binding<Bool?>, restrictiveValue: Bool) -> some View {
        RoseToggleRow(title: t(title), isOn: Binding(
            get: { binding.wrappedValue == restrictiveValue },
            set: { binding.wrappedValue = $0 ? restrictiveValue : nil }
        ))
    }
}
