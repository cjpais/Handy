import SwiftUI

enum AutomationTab: String, CaseIterable, Identifiable, Sendable {
    case dictionary
    case replacements
    case snippets
    case profiles
    case voiceCommands

    var id: String { rawValue }

    var title: String {
        switch self {
        case .dictionary: return "Dictionary"
        case .replacements: return "Replacements"
        case .snippets: return "Snippets"
        case .profiles: return "App Profiles"
        case .voiceCommands: return "Voice Commands"
        }
    }

    var systemImage: String {
        switch self {
        case .dictionary: return "character.book.closed"
        case .replacements: return "arrow.left.arrow.right"
        case .snippets: return "text.badge.plus"
        case .profiles: return "app.badge"
        case .voiceCommands: return "waveform"
        }
    }
}

enum AppProfilePreset: String, CaseIterable {
    case coding = "Coding"
    case messaging = "Messaging"
    case email = "Email"
    case terminal = "Terminal"
    case aiPrompts = "AI Prompts"

    func profile(id: String, strings: L10n) -> AppProfile {
        var profile = AppProfile(id: id, name: strings(rawValue))
        profile.autoSubmit = false
        switch self {
        case .coding:
            profile.appBundleIds = ["com.apple.dt.Xcode", "com.microsoft.VSCode", "com.todesktop.230313mzl4w4u92"]
            profile.formattingPrompt = strings("Preserve identifiers, paths, and code. Format dictated code and technical prose with minimal changes. Return only the result.")
        case .messaging:
            profile.appBundleIds = ["com.apple.MobileSMS", "com.tinyspeck.slackmacgap", "ru.keepcoder.Telegram"]
            profile.formattingPrompt = strings("Format the dictation as a concise chat message. Keep the tone and language. Return only the message.")
        case .email:
            profile.appBundleIds = ["com.apple.mail", "com.microsoft.Outlook"]
            profile.formattingPrompt = strings("Format the dictation as an email with readable paragraphs. Preserve supplied names and details. Return only the email.")
        case .terminal:
            profile.appBundleIds = ["com.apple.Terminal", "com.googlecode.iterm2", "dev.warp.Warp-Stable"]
            profile.voiceCommandsEnabled = false
            profile.privacyModeRamOnly = true
            profile.redactSecretsBeforeLlm = true
            profile.contextAwarePostProcessing = false
            profile.includeRecentHistoryContext = false
        case .aiPrompts:
            profile.appBundleIds = ["com.openai.chat", "com.anthropic.claudefordesktop"]
            profile.formattingPrompt = strings("Organize the dictation into a clear AI prompt. Preserve the request, constraints, and examples. Return only the prompt.")
        }
        profile.postProcessEnabled = self != .terminal
        return profile
    }
}

/// Local state for the Automation section. Kept off SwiftUI `@State` macros so
/// Command Line Tools builds keep working.
@MainActor
@Observable
final class AutomationState {
    var tab: AutomationTab = .dictionary
    var dictionary: [String] = []
    var replacements: [ReplacementRule] = []
    var snippets: [VoiceSnippet] = []
    var profiles: [AppProfile] = []
    var prompts: [LLMPrompt] = []
    var installedModels: [ModelInfo] = []
    var providers: [PostProcessProviderInfo] = []
    var voiceCommandsEnabled = false
    var activeApp: ActiveAppResponse?
    var appProfilesEnabled = true
    var lastError: String?
    var busy = false

    // Dictionary draft
    var newWord = ""

    // Replacement draft
    var newPattern = ""
    var newReplacement = ""
    var newIsRegex = false
    var newCaseSensitive = false
    var newReplacementEnabled = true

    // Snippet draft
    var newTrigger = ""
    var newExpansion = ""
    var newSnippetCommandOnly = false

    // Profile sheet
    var profileSheetPresented = false
    var profileDraft = AppProfile(id: "", name: "")
    var editingProfile = false
    var profileBundleIdsDraft = ""
    var profileAppPatternsDraft = ""
    var profileWordsDraft = ""
    var savingProfile = false
    var profileSheetError: String?

    var matchedProfile: AppProfile? {
        guard let id = activeApp?.matchedProfileId else { return nil }
        return profiles.first { $0.id == id }
    }

    // MARK: - Loading

    func refresh(client: ControlApiClient) async {
        busy = true
        defer { busy = false }
        do {
            async let dictionaryRequest = client.getDictionary()
            async let replacementsRequest = client.getReplacements()
            async let snippetsRequest = client.getSnippets()
            async let profilesRequest = client.getProfiles()
            async let promptsRequest = client.getPrompts()
            async let activeAppRequest = client.getActiveApp()
            async let settingsRequest = client.getExtendedSettings()
            async let modelsRequest = client.getModels()

            let dictionary = try await dictionaryRequest
            let replacements = try await replacementsRequest
            let snippets = try await snippetsRequest
            let profiles = try await profilesRequest
            let promptsResponse = try await promptsRequest
            let activeApp = try await activeAppRequest
            let settings = try await settingsRequest
            let models = try await modelsRequest

            self.dictionary = dictionary
            self.replacements = replacements
            self.snippets = snippets
            self.profiles = profiles
            self.prompts = promptsResponse.prompts
            self.activeApp = activeApp
            self.appProfilesEnabled = settings.appProfilesEnabled
            self.voiceCommandsEnabled = settings.voiceCommandsEnabled
            self.providers = settings.postProcessProviders
            self.installedModels = models.filter { $0.isDownloaded && !$0.isDownloading }
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func refreshActiveApp(client: ControlApiClient) async {
        if let active = try? await client.getActiveApp() {
            activeApp = active
        }
    }

    // MARK: - Dictionary

    func addWord(client: ControlApiClient) async {
        let word = newWord.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !word.isEmpty else { return }
        do {
            dictionary = try await client.updateDictionary(add: [word])
            newWord = ""
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func removeWord(_ word: String, client: ControlApiClient) async {
        do {
            dictionary = try await client.updateDictionary(remove: [word])
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    // MARK: - Replacements

    func addReplacement(client: ControlApiClient) async {
        let pattern = newPattern.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !pattern.isEmpty else {
            lastError = "Pattern cannot be empty."
            return
        }
        let rule = ReplacementRule(
            id: "replacement_\(UUID().uuidString.lowercased())",
            pattern: pattern,
            replacement: newReplacement,
            isRegex: newIsRegex,
            caseSensitive: newCaseSensitive,
            enabled: newReplacementEnabled
        )
        do {
            let saved = try await client.upsertReplacement(rule)
            if let index = replacements.firstIndex(where: { $0.id == saved.id }) {
                replacements[index] = saved
            } else {
                replacements.append(saved)
            }
            newPattern = ""
            newReplacement = ""
            newIsRegex = false
            newCaseSensitive = false
            newReplacementEnabled = true
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func setReplacementEnabled(_ rule: ReplacementRule, enabled: Bool, client: ControlApiClient) async {
        var updated = rule
        updated.enabled = enabled
        do {
            let saved = try await client.upsertReplacement(updated)
            if let index = replacements.firstIndex(where: { $0.id == saved.id }) {
                replacements[index] = saved
            }
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func deleteReplacement(_ rule: ReplacementRule, client: ControlApiClient) async {
        do {
            replacements = try await client.deleteReplacement(id: rule.id)
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    // MARK: - Snippets

    func addSnippet(client: ControlApiClient) async {
        let trigger = newTrigger.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trigger.isEmpty else {
            lastError = "Trigger cannot be empty."
            return
        }
        let snippet = VoiceSnippet(
            id: "snippet_\(UUID().uuidString.lowercased())",
            trigger: trigger,
            expansion: newExpansion,
            commandOnly: newSnippetCommandOnly
        )
        do {
            let saved = try await client.upsertSnippet(snippet)
            if let index = snippets.firstIndex(where: { $0.id == saved.id }) {
                snippets[index] = saved
            } else {
                snippets.append(saved)
            }
            newTrigger = ""
            newExpansion = ""
            newSnippetCommandOnly = false
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func setSnippetEnabled(_ snippet: VoiceSnippet, enabled: Bool, client: ControlApiClient) async {
        var updated = snippet
        updated.enabled = enabled
        do {
            let saved = try await client.upsertSnippet(updated)
            if let index = snippets.firstIndex(where: { $0.id == saved.id }) {
                snippets[index] = saved
            }
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func deleteSnippet(_ snippet: VoiceSnippet, client: ControlApiClient) async {
        do {
            snippets = try await client.deleteSnippet(id: snippet.id)
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    // MARK: - Profiles

    func setAppProfilesEnabled(_ enabled: Bool, client: ControlApiClient) async {
        do {
            let updated = try await client.patchExtendedSettings(
                JSONSettingsPatch(["app_profiles_enabled": .bool(enabled)])
            )
            appProfilesEnabled = updated.appProfilesEnabled
            lastError = nil
            await refreshActiveApp(client: client)
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func setProfileEnabled(_ profile: AppProfile, enabled: Bool, client: ControlApiClient) async {
        var updated = profile
        updated.enabled = enabled
        do {
            let saved = try await client.upsertProfile(updated)
            upsertProfile(saved)
            lastError = nil
            await refreshActiveApp(client: client)
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func deleteProfile(_ profile: AppProfile, client: ControlApiClient) async {
        do {
            profiles = try await client.deleteProfile(id: profile.id)
            lastError = nil
            await refreshActiveApp(client: client)
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func setVoiceCommandsEnabled(_ enabled: Bool, client: ControlApiClient) async {
        do {
            let updated = try await client.patchExtendedSettings(
                JSONSettingsPatch(["voice_commands_enabled": .bool(enabled)])
            )
            voiceCommandsEnabled = updated.voiceCommandsEnabled
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func beginAddingProfile(preset: AppProfilePreset? = nil, strings: L10n) {
        let id = "profile_\(UUID().uuidString.lowercased())"
        openProfile(preset?.profile(id: id, strings: strings) ?? AppProfile(id: id, name: ""), editing: false)
    }

    func openProfile(_ profile: AppProfile, editing: Bool = true) {
        profileDraft = profile
        editingProfile = editing
        profileBundleIdsDraft = profile.appBundleIds.joined(separator: ", ")
        profileAppPatternsDraft = profile.appNamePatterns.joined(separator: ", ")
        profileWordsDraft = profile.customWords.joined(separator: ", ")
        profileSheetError = nil
        profileSheetPresented = true
    }

    func profileToSave() -> AppProfile {
        var profile = profileDraft
        profile.name = profile.name.trimmingCharacters(in: .whitespacesAndNewlines)
        if profileBundleIdsDraft != profile.appBundleIds.joined(separator: ", ") {
            profile.appBundleIds = Self.parseList(profileBundleIdsDraft)
        }
        if profileAppPatternsDraft != profile.appNamePatterns.joined(separator: ", ") {
            profile.appNamePatterns = Self.parseList(profileAppPatternsDraft)
        }
        if profileWordsDraft != profile.customWords.joined(separator: ", ") {
            profile.customWords = Self.parseList(profileWordsDraft)
        }
        return profile
    }

    func saveProfileDraft(client: ControlApiClient) async {
        guard !savingProfile else { return }
        let profile = profileToSave()
        guard !profile.name.isEmpty else {
            profileSheetError = "Name cannot be empty."
            return
        }
        guard !profile.appBundleIds.isEmpty || !profile.appNamePatterns.isEmpty else {
            profileSheetError = "Add at least one bundle ID or app name pattern."
            return
        }
        savingProfile = true
        defer { savingProfile = false }
        do {
            let saved = try await client.upsertProfile(profile)
            upsertProfile(saved)
            profileSheetPresented = false
            profileSheetError = nil
            lastError = nil
            await refreshActiveApp(client: client)
        } catch {
            profileSheetError = MainWindowModel.errorMessage(error)
        }
    }

    private func upsertProfile(_ profile: AppProfile) {
        if let index = profiles.firstIndex(where: { $0.id == profile.id }) {
            profiles[index] = profile
        } else {
            profiles.append(profile)
        }
    }

    private static func parseList(_ raw: String) -> [String] {
        raw.split(whereSeparator: { $0 == "," || $0 == "\n" })
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    func promptName(for id: String?) -> String? {
        guard let id, !id.isEmpty else { return nil }
        if let prompt = prompts.first(where: { $0.id == id }) {
            return prompt.name
        }
        return id
    }
}

struct AutomationView: View {
    @Environment(\.strings) private var t
    @Bindable var model: MainWindowModel
    let client: ControlApiClient
    @ViewState private var state: AutomationState

    init(
        model: MainWindowModel,
        client: ControlApiClient,
        state: AutomationState = AutomationState()
    ) {
        self.model = model
        self.client = client
        _state = State(initialValue: state)
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            if let error = state.lastError, !error.isEmpty {
                errorBanner(error)
                Divider()
            }
            switch state.tab {
            case .dictionary:
                dictionaryForm
            case .replacements:
                replacementsForm
            case .snippets:
                snippetsForm
            case .profiles:
                profilesForm
            case .voiceCommands:
                voiceCommandsForm
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .sheet(isPresented: profileSheetBinding) {
            ProfileEditorSheet(state: state, client: client)
        }
        .task(id: model.visibleSection) {
            await model.refreshSettingsPage(.automation) {
                await state.refresh(client: client)
                return state.lastError == nil
            }
        }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didActivateApplicationNotification)) { _ in
            guard model.visibleSection == .automation, state.tab == .profiles else { return }
            Task { await state.refreshActiveApp(client: client) }
        }
        .onChange(of: state.tab) { _, tab in
            if tab == .profiles { Task { await state.refreshActiveApp(client: client) } }
        }
    }

    private var header: some View {
        HStack(spacing: 10) {
            RoseSegmentedPill(title: t("Automation Section"), selection: $state.tab,
                              options: AutomationTab.allCases) { t($0.title) }
            Spacer(minLength: 8)
            Button {
                Task { await state.refresh(client: client) }
            } label: {
                Label(t("Refresh"), systemImage: "arrow.clockwise")
                    .labelStyle(.iconOnly)
            }
            .controlSize(.small)
            .disabled(state.busy)
            .help(t("Refresh automation data"))
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
    }

    // MARK: - Dictionary

    private var dictionaryForm: some View {
        RoseSettingsPage {
            RoseSectionCard {
                RoseSettingRow(title: t("Add a word or phrase")) {
                    HStack(spacing: 8) {
                        TextField(t("Add a word or phrase"), text: $state.newWord, prompt: Text(""))
                            .modifier(RoseTextFieldStyle())
                            .frame(maxWidth: 220)
                            .onSubmit { Task { await state.addWord(client: client) } }
                        Button(t("Add")) {
                            Task { await state.addWord(client: client) }
                        }
                        .disabled(state.newWord.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                }
            } header: {
                Text(t("Add Custom Word"))
            } footer: {
                Text(t("Custom words bias transcription toward names, jargon, and rare terms."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            RoseSectionCard(t("Custom Words")) {
                if state.dictionary.isEmpty {
                    Text(t("No custom words yet."))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(state.dictionary, id: \.self) { word in
                        HStack(spacing: 8) {
                            Image(systemName: "textformat")
                                .foregroundStyle(.secondary)
                            Text(word)
                            Spacer(minLength: 8)
                            Button(role: .destructive) {
                                Task { await state.removeWord(word, client: client) }
                            } label: {
                                Image(systemName: "trash")
                            }
                            .buttonStyle(RosePillButtonStyle(tone: .destructive))
                            .help(t("Remove") + " \(word)")
                            .accessibilityLabel(t("Remove") + " \(word)")
                        }
                    }
                }
            }
        }

    }

    // MARK: - Replacements

    private var replacementsForm: some View {
        RoseSettingsPage {
            RoseSectionCard {
                RoseSettingRow(title: t("Pattern")) {
                    TextField(t("Pattern"), text: $state.newPattern, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                }
                RoseSettingRow(title: t("Replacement")) {
                    TextField(t("Replacement"), text: $state.newReplacement, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                }
                RoseToggleRow(title: t("Regular Expression"), isOn: $state.newIsRegex)
                RoseToggleRow(title: t("Case Sensitive"), isOn: $state.newCaseSensitive)
                RoseToggleRow(title: t("Enabled"), isOn: $state.newReplacementEnabled)
                HStack {
                    Spacer()
                    Button(t("Add Replacement")) {
                        Task { await state.addReplacement(client: client) }
                    }
                    .disabled(state.newPattern.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            } header: {
                Text(t("New Replacement"))
            } footer: {
                Text(t("Replacements apply to transcripts after transcription. Use regular expressions for pattern matching."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            RoseSectionCard(t("Replacements")) {
                if state.replacements.isEmpty {
                    Text(t("No replacement rules yet."))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(state.replacements) { rule in
                        replacementRow(rule)
                    }
                }
            }
        }

    }

    private func replacementRow(_ rule: ReplacementRule) -> some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 6) {
                    Text(rule.pattern)
                        .font(.callout.monospaced())
                    Image(systemName: "arrow.right")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                    Text(rule.replacement)
                        .font(.callout)
                }
                HStack(spacing: 6) {
                    if rule.isRegex {
                        badge(t("Regex"))
                    }
                    if rule.caseSensitive {
                        badge(t("Case Sensitive"))
                    }
                    if !rule.enabled {
                        badge(t("Disabled"))
                    }
                }
            }
            Spacer(minLength: 8)
            RoseSettingSwitch(title: rule.pattern, isOn: Binding(
                get: { rule.enabled },
                set: { value in
                    Task { await state.setReplacementEnabled(rule, enabled: value, client: client) }
                }
            ))
            Button(role: .destructive) {
                Task { await state.deleteReplacement(rule, client: client) }
            } label: {
                Image(systemName: "trash")
            }
            .buttonStyle(RosePillButtonStyle(tone: .destructive))
            .help(t("Delete replacement"))
            .accessibilityLabel(t("Delete replacement"))
        }
        .padding(.vertical, 2)
    }

    // MARK: - Snippets

    private var snippetsForm: some View {
        RoseSettingsPage {
            RoseSectionCard {
                RoseSettingRow(title: t("Trigger")) {
                    TextField(t("Trigger"), text: $state.newTrigger, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                }
                RoseSettingRow(title: t("Expansion")) {
                    TextField(t("Expansion"), text: $state.newExpansion, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                }
                RoseToggleRow(title: t("Only expand as a voice command"), isOn: $state.newSnippetCommandOnly)
                HStack {
                    Button(t("Email Snippet")) {
                        state.newTrigger = t("my email")
                        state.newSnippetCommandOnly = true
                    }
                    Spacer()
                    Button(t("Add Snippet")) {
                        Task { await state.addSnippet(client: client) }
                    }
                    .disabled(state.newTrigger.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || state.newExpansion.isEmpty)
                }
            } header: {
                Text(t("New Snippet"))
            } footer: {
                Text(t("Say “insert snippet” and its trigger to expand a snippet as a voice command."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            RoseSectionCard(t("Snippets")) {
                if state.snippets.isEmpty {
                    Text(t("No snippets yet."))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(state.snippets) { snippet in
                        snippetRow(snippet)
                    }
                }
            }
        }

    }

    private func snippetRow(_ snippet: VoiceSnippet) -> some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                Text(snippet.trigger)
                    .font(.callout.weight(.medium))
                if snippet.commandOnly {
                    badge(t("Voice Command Only"))
                }
                HStack(spacing: 6) {
                    Image(systemName: "arrow.right")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                    Text(snippet.expansion)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 8)
            RoseSettingSwitch(title: snippet.trigger, isOn: Binding(
                get: { snippet.enabled },
                set: { value in
                    Task { await state.setSnippetEnabled(snippet, enabled: value, client: client) }
                }
            ))
            Button(role: .destructive) {
                Task { await state.deleteSnippet(snippet, client: client) }
            } label: {
                Image(systemName: "trash")
            }
            .buttonStyle(RosePillButtonStyle(tone: .destructive))
            .help(t("Delete snippet"))
            .accessibilityLabel(t("Delete snippet"))
        }
        .padding(.vertical, 2)
    }

    private var voiceCommandsForm: some View {
        RoseSettingsPage {
            RoseSectionCard {
                RoseToggleRow(title: t("Enable Voice Commands"), isOn: Binding(
                    get: { state.voiceCommandsEnabled },
                    set: { enabled in Task { await state.setVoiceCommandsEnabled(enabled, client: client) } }
                ))
            } header: {
                Text(t("Voice Commands"))
            } footer: {
                Text(t("Say one command by itself in a supported editable field. With voice commands on, Handy ignores Insert on Pause and inserts text when recording ends."))
            }
            RoseSectionCard(t("Text Commands")) {
                Text(t("New line · New paragraph"))
                Text(t("Undo last insertion · Delete last sentence"))
                Text(t("Insert snippet ‹trigger›"))
            }
            RoseSectionCard(t("Selection Commands")) {
                Text(t("Select text first. These commands send the selection to your post-processing provider."))
                    .foregroundStyle(.secondary)
                Text(t("Shorten selection · Make a checklist"))
                Text(t("Translate to English · Translate to Russian"))
            }
        }
    }

    // MARK: - Profiles

    private var profilesForm: some View {
        RoseSettingsPage {
            RoseSectionCard {
                activeAppRow
                RoseToggleRow(title: t("Enable App Profiles"), isOn: appProfilesEnabledBinding)
            } header: {
                Text(t("Active App"))
            } footer: {
                Text(t("Profiles apply when dictation starts in a matching app."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            RoseSectionCard(t("Profiles")) {
                if state.profiles.isEmpty {
                    Text(t("No app profiles yet."))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(state.profiles) { profile in
                        profileRow(profile)
                    }
                }
                Menu {
                    Button(t("Blank Profile")) { state.beginAddingProfile(strings: t) }
                    ForEach(AppProfilePreset.allCases, id: \.self) { preset in
                        Button(t(preset.rawValue)) { state.beginAddingProfile(preset: preset, strings: t) }
                    }
                } label: {
                    Label(t("Add Profile"), systemImage: "plus")
                }
                .controlSize(.small)
            }
        }

    }

    private var activeAppRow: some View {
        HStack(alignment: .center, spacing: 10) {
            Image(systemName: "app.badge")
                .font(.title3)
                .foregroundStyle(.secondary)
            VStack(alignment: .leading, spacing: 2) {
                Text(activeAppTitle)
                    .font(.callout.weight(.medium))
                if let bundleId = state.activeApp?.bundleId, !bundleId.isEmpty {
                    Text(bundleId)
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                }
            }
            Spacer(minLength: 8)
            if let matched = state.matchedProfile {
                badge(t("Matched") + ": \(matched.name)", color: .green)
            } else if let matchedId = state.activeApp?.matchedProfileId, !matchedId.isEmpty {
                badge(t("Matched") + ": \(matchedId)", color: .green)
            } else {
                badge(t("No Match"), color: .secondary)
            }
        }
        .padding(.vertical, 2)
    }

    private var activeAppTitle: String {
        guard let active = state.activeApp else { return t("No foreground app") }
        if let name = active.appName, !name.isEmpty { return name }
        return t("Foreground App")
    }

    private func profileRow(_ profile: AppProfile) -> some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(alignment: .leading, spacing: 4) {
                Text(profile.name)
                    .font(.body.weight(.medium))
                if !profile.appBundleIds.isEmpty {
                    matchRow(label: t("Bundle ID"), value: profile.appBundleIds.joined(separator: ", "))
                }
                if !profile.appNamePatterns.isEmpty {
                    matchRow(label: t("App Match"), value: profile.appNamePatterns.joined(separator: ", "))
                }
                HStack(spacing: 6) {
                    badge(postProcessOverrideText(profile))
                    badge(promptOverrideText(profile))
                    if !profile.enabled {
                        badge(t("Disabled"))
                    }
                }
            }
            Spacer(minLength: 8)
            RoseSettingSwitch(title: profile.name, isOn: Binding(
                get: { profile.enabled },
                set: { value in
                    Task { await state.setProfileEnabled(profile, enabled: value, client: client) }
                }
            ))
            Button {
                state.openProfile(profile)
            } label: {
                Image(systemName: "pencil")
            }
            .buttonStyle(RosePillButtonStyle())
            .help(t("Edit Profile"))
            .accessibilityLabel(t("Edit Profile"))
            Button(role: .destructive) {
                Task { await state.deleteProfile(profile, client: client) }
            } label: {
                Image(systemName: "trash")
            }
            .buttonStyle(RosePillButtonStyle(tone: .destructive))
            .help(t("Delete profile"))
            .accessibilityLabel(t("Delete profile"))
        }
        .padding(.vertical, 2)
    }

    private func matchRow(label: String, value: String) -> some View {
        HStack(spacing: 4) {
            Text("\(label):")
                .font(.caption2)
                .foregroundStyle(.tertiary)
            Text(value)
                .font(.caption.monospaced())
                .foregroundStyle(.secondary)
                .lineLimit(2)
        }
    }

    private func postProcessOverrideText(_ profile: AppProfile) -> String {
        switch profile.postProcessEnabled {
        case true?: return t("Post-process: On")
        case false?: return t("Post-process: Off")
        case nil: return t("Post-process: Global")
        }
    }

    private func promptOverrideText(_ profile: AppProfile) -> String {
        if profile.formattingPrompt != nil { return t("Formatting Instructions") }
        if let name = state.promptName(for: profile.postProcessPromptId) {
            return t("Prompt") + ": \(name)"
        }
        return t("Prompt: Global")
    }

    private var appProfilesEnabledBinding: Binding<Bool> {
        Binding(
            get: { state.appProfilesEnabled },
            set: { value in
                Task { await state.setAppProfilesEnabled(value, client: client) }
            }
        )
    }

    private var profileSheetBinding: Binding<Bool> {
        Binding(
            get: { state.profileSheetPresented },
            set: { state.profileSheetPresented = $0 }
        )
    }

    // MARK: - Shared

    private func badge(_ text: String, color: Color = .secondary) -> some View {
        Text(text)
            .font(.caption2.weight(.medium))
            .foregroundStyle(color)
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

private struct ProfileEditorSheet: View {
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
