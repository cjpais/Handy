import SwiftUI

enum AutomationTab: String, CaseIterable, Identifiable, Sendable {
    case dictionary
    case replacements
    case snippets
    case profiles

    var id: String { rawValue }

    var title: String {
        switch self {
        case .dictionary: return "Dictionary"
        case .replacements: return "Replacements"
        case .snippets: return "Snippets"
        case .profiles: return "App Profiles"
        }
    }

    var systemImage: String {
        switch self {
        case .dictionary: return "character.book.closed"
        case .replacements: return "arrow.left.arrow.right"
        case .snippets: return "text.badge.plus"
        case .profiles: return "app.badge"
        }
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

    // Profile sheet
    var profileSheetPresented = false
    var profileNameDraft = ""
    var profileBundleIdsDraft = ""
    var profileAppPatternsDraft = ""
    var profilePostProcessOverride = "inherit"
    var profilePromptOverride = ""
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

            let dictionary = try await dictionaryRequest
            let replacements = try await replacementsRequest
            let snippets = try await snippetsRequest
            let profiles = try await profilesRequest
            let promptsResponse = try await promptsRequest
            let activeApp = try await activeAppRequest
            let settings = try await settingsRequest

            self.dictionary = dictionary
            self.replacements = replacements
            self.snippets = snippets
            self.profiles = profiles
            self.prompts = promptsResponse.prompts
            self.activeApp = activeApp
            self.appProfilesEnabled = settings.appProfilesEnabled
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
            enabled: true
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

    func beginAddingProfile() {
        profileNameDraft = ""
        profileBundleIdsDraft = ""
        profileAppPatternsDraft = ""
        profilePostProcessOverride = "inherit"
        profilePromptOverride = ""
        profileSheetError = nil
        profileSheetPresented = true
    }

    func saveProfileDraft(client: ControlApiClient) async {
        let name = profileNameDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty else {
            profileSheetError = "Name cannot be empty."
            return
        }
        let bundles = Self.parseList(profileBundleIdsDraft)
        let patterns = Self.parseList(profileAppPatternsDraft)
        guard !bundles.isEmpty || !patterns.isEmpty else {
            profileSheetError = "Add at least one bundle ID or app name pattern."
            return
        }
        let postProcess: Bool?
        switch profilePostProcessOverride {
        case "on": postProcess = true
        case "off": postProcess = false
        default: postProcess = nil
        }
        let promptId = profilePromptOverride.isEmpty ? nil : profilePromptOverride
        let request = ProfileCreateRequest(
            id: "profile_\(UUID().uuidString.lowercased())",
            name: name,
            enabled: true,
            appBundleIds: bundles,
            appNamePatterns: patterns,
            postProcessEnabled: postProcess,
            postProcessPromptId: promptId
        )
        do {
            let saved = try await client.createProfile(request)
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
                HStack {
                    Spacer()
                    Button(t("Add Snippet")) {
                        Task { await state.addSnippet(client: client) }
                    }
                    .disabled(state.newTrigger.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            } header: {
                Text(t("New Snippet"))
            } footer: {
                Text(t("Saying a trigger expands it to the full text in the transcript."))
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

    // MARK: - Profiles

    private var profilesForm: some View {
        RoseSettingsPage {
            RoseSectionCard {
                activeAppRow
                RoseToggleRow(title: t("Enable App Profiles"), isOn: appProfilesEnabledBinding)
            } header: {
                Text(t("Active App"))
            } footer: {
                Text(t("App Profiles override language, post-processing, and prompts based on the frontmost application."))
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
                Button {
                    state.beginAddingProfile()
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
            Text(t("Add App Profile"))
                .font(.headline)
            RoseSettingsPage {
                RoseSettingRow(title: t("Name")) {
                    TextField(t("Name"), text: $state.profileNameDraft, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                }
                RoseSettingRow(title: t("Bundle IDs (comma separated)")) {
                    TextField(t("Bundle IDs (comma separated)"), text: $state.profileBundleIdsDraft, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                }
                RoseSettingRow(title: t("App Name Patterns (comma separated)")) {
                    TextField(t("App Name Patterns (comma separated)"), text: $state.profileAppPatternsDraft, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                }
                RoseMenuPickerRow(t("Post-Processing Override"), selection: $state.profilePostProcessOverride) {
                    Text(t("Use Global")).tag("inherit")
                    Text(t("Always On")).tag("on")
                    Text(t("Always Off")).tag("off")
                }
                RoseMenuPickerRow(t("Prompt Override"), selection: $state.profilePromptOverride) {
                    Text(t("Use Global")).tag("")
                    ForEach(state.prompts) { prompt in
                        Text(prompt.name).tag(prompt.id)
                    }
                }
            }

            .frame(minHeight: 240)
            if let error = state.profileSheetError, !error.isEmpty {
                Text(t(error))
                    .font(.caption)
                    .foregroundStyle(RoseGlass.amber)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Spacer()
                Button(t("Cancel")) {
                    state.profileSheetPresented = false
                }
                .keyboardShortcut(.cancelAction)
                Button(t("Add Profile")) {
                    Task { await state.saveProfileDraft(client: client) }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(state.profileNameDraft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .buttonStyle(RosePillButtonStyle())
        .padding(20)
        .frame(width: 480)
    }
}
