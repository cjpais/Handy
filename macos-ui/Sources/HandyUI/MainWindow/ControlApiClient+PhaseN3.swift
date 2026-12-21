import Foundation

// MARK: - Native editor status (`GET /v1/editor/status`)

/// Service-level block embedded in `editor` from `editor/runtime.rs`.
struct NativeEditorServiceStatus: Codable, Equatable, Sendable {
    var active: String?
    var promptBackend: String?
    var postProcessBackend: String?
    var opencodeModel: String?
    var mlxBytes: Int?
    var cacheBytes: Int?
    var ticketEnabled: Bool?

    enum CodingKeys: String, CodingKey {
        case active
        case promptBackend = "prompt_backend"
        case postProcessBackend = "post_process_backend"
        case opencodeModel = "opencode_model"
        case mlxBytes = "mlx_bytes"
        case cacheBytes = "cache_bytes"
        case ticketEnabled = "ticket_enabled"
    }

    init(
        active: String? = nil,
        promptBackend: String? = nil,
        postProcessBackend: String? = nil,
        opencodeModel: String? = nil,
        mlxBytes: Int? = nil,
        cacheBytes: Int? = nil,
        ticketEnabled: Bool? = nil
    ) {
        self.active = active
        self.promptBackend = promptBackend
        self.postProcessBackend = postProcessBackend
        self.opencodeModel = opencodeModel
        self.mlxBytes = mlxBytes
        self.cacheBytes = cacheBytes
        self.ticketEnabled = ticketEnabled
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        active = try container.decodeIfPresent(String.self, forKey: .active)
        promptBackend = try container.decodeIfPresent(String.self, forKey: .promptBackend)
        postProcessBackend = try container.decodeIfPresent(String.self, forKey: .postProcessBackend)
        opencodeModel = try container.decodeIfPresent(String.self, forKey: .opencodeModel)
        mlxBytes = try container.decodeIfPresent(Int.self, forKey: .mlxBytes)
        cacheBytes = try container.decodeIfPresent(Int.self, forKey: .cacheBytes)
        ticketEnabled = try container.decodeIfPresent(Bool.self, forKey: .ticketEnabled)
    }
}

/// `GET /v1/editor/status` — matches `EditorRuntime::status_json`.
struct NativeEditorStatus: Codable, Equatable, Sendable {
    var nativeEditorEnabled: Bool
    var compatPort: Int
    var compatRunning: Bool
    var serviceRunning: Bool
    var boundPort: Int?
    var editor: NativeEditorServiceStatus?

    enum CodingKeys: String, CodingKey {
        case nativeEditorEnabled = "native_editor_enabled"
        case compatPort = "compat_port"
        case compatRunning = "compat_running"
        case serviceRunning = "service_running"
        case boundPort = "bound_port"
        case editor
    }

    init(
        nativeEditorEnabled: Bool = false,
        compatPort: Int = 61966,
        compatRunning: Bool = false,
        serviceRunning: Bool = false,
        boundPort: Int? = nil,
        editor: NativeEditorServiceStatus? = nil
    ) {
        self.nativeEditorEnabled = nativeEditorEnabled
        self.compatPort = compatPort
        self.compatRunning = compatRunning
        self.serviceRunning = serviceRunning
        self.boundPort = boundPort
        self.editor = editor
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        nativeEditorEnabled = try container.decodeIfPresent(Bool.self, forKey: .nativeEditorEnabled) ?? false
        compatPort = try container.decodeIfPresent(Int.self, forKey: .compatPort) ?? 61966
        compatRunning = try container.decodeIfPresent(Bool.self, forKey: .compatRunning) ?? false
        serviceRunning = try container.decodeIfPresent(Bool.self, forKey: .serviceRunning) ?? false
        boundPort = try container.decodeIfPresent(Int.self, forKey: .boundPort)
        editor = try container.decodeIfPresent(NativeEditorServiceStatus.self, forKey: .editor)
    }

    /// Port the runtime is bound to, falling back to the compat port setting.
    var displayPort: Int { boundPort ?? compatPort }

    /// Short badge text for the live editor status row.
    var badgeText: String {
        if serviceRunning {
            return "Running on :\(displayPort)"
        }
        return nativeEditorEnabled ? "Not Running" : "Disabled"
    }

    var backendName: String? {
        guard let editor else { return nil }
        for candidate in [editor.promptBackend, editor.postProcessBackend] {
            if let candidate, !candidate.isEmpty { return candidate }
        }
        return nil
    }
}

// MARK: - Prompts

/// Matches `settings::LLMPrompt`.
struct LLMPrompt: Codable, Equatable, Sendable, Identifiable {
    var id: String
    var name: String
    var prompt: String
}

/// `GET /v1/prompts` and `DELETE /v1/prompts/{id}` payload.
struct PromptsResponse: Codable, Equatable, Sendable {
    var prompts: [LLMPrompt]
    var selectedPromptId: String?

    enum CodingKeys: String, CodingKey {
        case prompts
        case selectedPromptId = "selected_prompt_id"
    }

    init(prompts: [LLMPrompt] = [], selectedPromptId: String? = nil) {
        self.prompts = prompts
        self.selectedPromptId = selectedPromptId
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        prompts = try container.decodeIfPresent([LLMPrompt].self, forKey: .prompts) ?? []
        selectedPromptId = try container.decodeIfPresent(String.self, forKey: .selectedPromptId)
    }
}

/// Body for `POST /v1/prompts` — matches `operations::PromptArgs`.
struct PromptUpsertRequest: Codable, Equatable, Sendable {
    var id: String?
    var name: String
    var prompt: String
    var select: Bool?

    init(id: String? = nil, name: String, prompt: String, select: Bool? = nil) {
        self.id = id
        self.name = name
        self.prompt = prompt
        self.select = select
    }
}

// MARK: - Dictionary

/// Body for `POST /v1/dictionary` — matches `operations::DictionaryArgs`.
struct DictionaryUpdateRequest: Codable, Equatable, Sendable {
    var add: [String]
    var remove: [String]

    init(add: [String] = [], remove: [String] = []) {
        self.add = add
        self.remove = remove
    }
}

// MARK: - Automation items

/// Matches `settings::ReplacementRule`.
struct ReplacementRule: Codable, Equatable, Sendable, Identifiable {
    var id: String
    var pattern: String
    var replacement: String
    var isRegex: Bool
    var caseSensitive: Bool
    var enabled: Bool

    enum CodingKeys: String, CodingKey {
        case id, pattern, replacement
        case isRegex = "is_regex"
        case caseSensitive = "case_sensitive"
        case enabled
    }

    init(
        id: String,
        pattern: String,
        replacement: String,
        isRegex: Bool = false,
        caseSensitive: Bool = false,
        enabled: Bool = true
    ) {
        self.id = id
        self.pattern = pattern
        self.replacement = replacement
        self.isRegex = isRegex
        self.caseSensitive = caseSensitive
        self.enabled = enabled
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        pattern = try container.decodeIfPresent(String.self, forKey: .pattern) ?? ""
        replacement = try container.decodeIfPresent(String.self, forKey: .replacement) ?? ""
        isRegex = try container.decodeIfPresent(Bool.self, forKey: .isRegex) ?? false
        caseSensitive = try container.decodeIfPresent(Bool.self, forKey: .caseSensitive) ?? false
        enabled = try container.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
    }
}

/// Matches `settings::VoiceSnippet`.
struct VoiceSnippet: Codable, Equatable, Sendable, Identifiable {
    var id: String
    var trigger: String
    var expansion: String
    var enabled: Bool

    init(id: String, trigger: String, expansion: String, enabled: Bool = true) {
        self.id = id
        self.trigger = trigger
        self.expansion = expansion
        self.enabled = enabled
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        trigger = try container.decodeIfPresent(String.self, forKey: .trigger) ?? ""
        expansion = try container.decodeIfPresent(String.self, forKey: .expansion) ?? ""
        enabled = try container.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
    }
}

/// Body for creating a profile with `POST /v1/profiles` (same keys as
/// `settings::AppProfile`). `AppProfile` in Models.swift already decodes the
/// server response; this mirrors the write shape with a memberwise initializer.
struct ProfileCreateRequest: Codable, Equatable, Sendable {
    var id: String
    var name: String
    var enabled: Bool
    var appBundleIds: [String]
    var appNamePatterns: [String]
    var selectedLanguage: String?
    var postProcessEnabled: Bool?
    var postProcessPromptId: String?
    var customWords: [String]
    var autoSubmit: Bool?

    enum CodingKeys: String, CodingKey {
        case id, name, enabled
        case appBundleIds = "app_bundle_ids"
        case appNamePatterns = "app_name_patterns"
        case selectedLanguage = "selected_language"
        case postProcessEnabled = "post_process_enabled"
        case postProcessPromptId = "post_process_prompt_id"
        case customWords = "custom_words"
        case autoSubmit = "auto_submit"
    }

    init(
        id: String,
        name: String,
        enabled: Bool = true,
        appBundleIds: [String] = [],
        appNamePatterns: [String] = [],
        selectedLanguage: String? = nil,
        postProcessEnabled: Bool? = nil,
        postProcessPromptId: String? = nil,
        customWords: [String] = [],
        autoSubmit: Bool? = nil
    ) {
        self.id = id
        self.name = name
        self.enabled = enabled
        self.appBundleIds = appBundleIds
        self.appNamePatterns = appNamePatterns
        self.selectedLanguage = selectedLanguage
        self.postProcessEnabled = postProcessEnabled
        self.postProcessPromptId = postProcessPromptId
        self.customWords = customWords
        self.autoSubmit = autoSubmit
    }
}

// MARK: - Debug / About payloads

enum OpenFolderKind: String, CaseIterable, Identifiable, Sendable {
    case recordings
    case logs
    case appData = "app_data"

    var id: String { rawValue }

    var title: String {
        switch self {
        case .recordings: return "Recordings"
        case .logs: return "Logs"
        case .appData: return "App Data"
        }
    }

    var systemImage: String {
        switch self {
        case .recordings: return "waveform"
        case .logs: return "doc.text"
        case .appData: return "externaldrive"
        }
    }
}

struct OpenFolderRequest: Codable, Equatable, Sendable {
    var kind: String
}

struct OpenFolderResponse: Codable, Equatable, Sendable {
    var ok: Bool
    var kind: String?
}

/// `GET /v1/ui/logs/tail?lines=N` — returns `{"lines": [...]}`.
struct LogTailResponse: Codable, Equatable, Sendable {
    var lines: [String]

    init(lines: [String] = []) {
        self.lines = lines
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        lines = try container.decodeIfPresent([String].self, forKey: .lines) ?? []
    }

    enum CodingKeys: String, CodingKey {
        case lines
    }
}

/// Body for `POST /v1/notices/dismiss`.
struct NoticeDismissRequest: Codable, Equatable, Sendable {
    var source: String?
    var code: String?
}

struct NoticeDismissResponse: Codable, Equatable, Sendable {
    var ok: Bool
    var cleared: Int?
}

/// Matches `notices::Notice` embedded in `GET /v1/status.active_notices`.
struct ActiveNotice: Codable, Equatable, Sendable, Identifiable {
    var code: String
    var level: String
    var source: String
    var detail: String?

    var id: String { "\(source):\(code)" }

    init(code: String, level: String = "error", source: String = "dictation", detail: String? = nil) {
        self.code = code
        self.level = level
        self.source = source
        self.detail = detail
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        code = try container.decodeIfPresent(String.self, forKey: .code) ?? ""
        level = try container.decodeIfPresent(String.self, forKey: .level) ?? "error"
        source = try container.decodeIfPresent(String.self, forKey: .source) ?? "dictation"
        detail = try container.decodeIfPresent(String.self, forKey: .detail)
    }

    enum CodingKeys: String, CodingKey {
        case code, level, source, detail
    }
}

/// Subset of `GET /v1/status` used by Debug notices and About.
struct StatusSnapshot: Decodable, Equatable, Sendable {
    var version: String
    var activeNotices: [ActiveNotice]

    enum CodingKeys: String, CodingKey {
        case version
        case activeNotices = "active_notices"
    }

    init(version: String = "", activeNotices: [ActiveNotice] = []) {
        self.version = version
        self.activeNotices = activeNotices
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        version = try container.decodeIfPresent(String.self, forKey: .version) ?? ""
        activeNotices = try container.decodeIfPresent([ActiveNotice].self, forKey: .activeNotices) ?? []
    }
}

// MARK: - Phase N3 settings payloads

/// Matches `settings::PostProcessProvider` as exposed by `GET /v1/settings`.
struct PostProcessProviderInfo: Codable, Equatable, Sendable, Identifiable {
    var id: String
    var label: String
    var baseUrl: String
    var allowBaseUrlEdit: Bool
    var modelsEndpoint: String?
    var supportsStructuredOutput: Bool
    var apiFormat: String
    var isEditorProvider: Bool

    enum CodingKeys: String, CodingKey {
        case id, label
        case baseUrl = "base_url"
        case allowBaseUrlEdit = "allow_base_url_edit"
        case modelsEndpoint = "models_endpoint"
        case supportsStructuredOutput = "supports_structured_output"
        case apiFormat = "api_format"
        case isEditorProvider = "is_editor_provider"
    }

    init(
        id: String,
        label: String,
        baseUrl: String,
        allowBaseUrlEdit: Bool = false,
        modelsEndpoint: String? = nil,
        supportsStructuredOutput: Bool = false,
        apiFormat: String = "openai",
        isEditorProvider: Bool = false
    ) {
        self.id = id
        self.label = label
        self.baseUrl = baseUrl
        self.allowBaseUrlEdit = allowBaseUrlEdit
        self.modelsEndpoint = modelsEndpoint
        self.supportsStructuredOutput = supportsStructuredOutput
        self.apiFormat = apiFormat
        self.isEditorProvider = isEditorProvider
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        label = try container.decodeIfPresent(String.self, forKey: .label) ?? id
        baseUrl = try container.decodeIfPresent(String.self, forKey: .baseUrl) ?? ""
        allowBaseUrlEdit = try container.decodeIfPresent(Bool.self, forKey: .allowBaseUrlEdit) ?? false
        modelsEndpoint = try container.decodeIfPresent(String.self, forKey: .modelsEndpoint)
        supportsStructuredOutput = try container.decodeIfPresent(Bool.self, forKey: .supportsStructuredOutput) ?? false
        apiFormat = try container.decodeIfPresent(String.self, forKey: .apiFormat) ?? "openai"
        isEditorProvider = try container.decodeIfPresent(Bool.self, forKey: .isEditorProvider) ?? false
    }

    /// JSON value for a full `post_process_providers` replacement patch.
    var jsonValue: PhaseN3JSONValue {
        .object([
            "id": .string(id),
            "label": .string(label),
            "base_url": .string(baseUrl),
            "allow_base_url_edit": .bool(allowBaseUrlEdit),
            "models_endpoint": modelsEndpoint.map { .string($0) } ?? .null,
            "supports_structured_output": .bool(supportsStructuredOutput),
            "api_format": .string(apiFormat),
            "is_editor_provider": .bool(isEditorProvider),
        ])
    }
}

/// Settings subset needed by Post-Processing and Advanced sections. Unknown
/// keys from `GET /v1/settings` are ignored; missing keys use Rust defaults.
struct PhaseN3Settings: Codable, Equatable, Sendable {
    var postProcessEnabled: Bool
    var postProcessProviderId: String
    var postProcessProviders: [PostProcessProviderInfo]
    var postProcessApiKeys: [String: String]
    var postProcessModels: [String: String]
    var postProcessSelectedPromptId: String?
    var nativeEditorEnabled: Bool
    var nativeEditorCompatPort: Int
    var vadEnabled: Bool
    var vadBackend: String
    var longFormChunking: Bool
    var lazyStreamClose: Bool
    var airpodsMode: Bool
    var fillerWordRemovalEnabled: Bool
    var appendTrailingSpace: Bool
    var clipboardHandling: String
    var pasteMethod: String
    var historyLimit: Int
    var recordingRetentionPeriod: String
    var privacyModeRamOnly: Bool
    var redactSecretsBeforeLlm: Bool
    var controlApiEnabled: Bool
    var controlApiPort: Int
    var hudRenderer: String
    var lazyMainWindow: Bool
    var appProfilesEnabled: Bool

    enum CodingKeys: String, CodingKey {
        case postProcessEnabled = "post_process_enabled"
        case postProcessProviderId = "post_process_provider_id"
        case postProcessProviders = "post_process_providers"
        case postProcessApiKeys = "post_process_api_keys"
        case postProcessModels = "post_process_models"
        case postProcessSelectedPromptId = "post_process_selected_prompt_id"
        case nativeEditorEnabled = "native_editor_enabled"
        case nativeEditorCompatPort = "native_editor_compat_port"
        case vadEnabled = "vad_enabled"
        case vadBackend = "vad_backend"
        case longFormChunking = "long_form_chunking"
        case lazyStreamClose = "lazy_stream_close"
        case airpodsMode = "airpods_mode"
        case fillerWordRemovalEnabled = "filler_word_removal_enabled"
        case appendTrailingSpace = "append_trailing_space"
        case clipboardHandling = "clipboard_handling"
        case pasteMethod = "paste_method"
        case historyLimit = "history_limit"
        case recordingRetentionPeriod = "recording_retention_period"
        case privacyModeRamOnly = "privacy_mode_ram_only"
        case redactSecretsBeforeLlm = "redact_secrets_before_llm"
        case controlApiEnabled = "control_api_enabled"
        case controlApiPort = "control_api_port"
        case hudRenderer = "hud_renderer"
        case lazyMainWindow = "lazy_main_window"
        case appProfilesEnabled = "app_profiles_enabled"
    }

    init() {
        postProcessEnabled = false
        postProcessProviderId = "openai"
        postProcessProviders = []
        postProcessApiKeys = [:]
        postProcessModels = [:]
        postProcessSelectedPromptId = nil
        nativeEditorEnabled = false
        nativeEditorCompatPort = 61966
        vadEnabled = true
        vadBackend = "silero"
        longFormChunking = true
        lazyStreamClose = false
        airpodsMode = false
        fillerWordRemovalEnabled = true
        appendTrailingSpace = false
        clipboardHandling = "dont_modify"
        pasteMethod = "ctrl_v"
        historyLimit = 5
        recordingRetentionPeriod = "preserve_limit"
        privacyModeRamOnly = false
        redactSecretsBeforeLlm = true
        controlApiEnabled = true
        controlApiPort = 18423
        hudRenderer = "webview"
        lazyMainWindow = false
        appProfilesEnabled = true
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        postProcessEnabled = try container.decodeIfPresent(Bool.self, forKey: .postProcessEnabled) ?? false
        postProcessProviderId = try container.decodeIfPresent(String.self, forKey: .postProcessProviderId) ?? "openai"
        postProcessProviders = try container.decodeIfPresent([PostProcessProviderInfo].self, forKey: .postProcessProviders) ?? []
        postProcessApiKeys = try container.decodeIfPresent([String: String].self, forKey: .postProcessApiKeys) ?? [:]
        postProcessModels = try container.decodeIfPresent([String: String].self, forKey: .postProcessModels) ?? [:]
        postProcessSelectedPromptId = try container.decodeIfPresent(String.self, forKey: .postProcessSelectedPromptId)
        nativeEditorEnabled = try container.decodeIfPresent(Bool.self, forKey: .nativeEditorEnabled) ?? false
        nativeEditorCompatPort = try container.decodeIfPresent(Int.self, forKey: .nativeEditorCompatPort) ?? 61966
        vadEnabled = try container.decodeIfPresent(Bool.self, forKey: .vadEnabled) ?? true
        vadBackend = try container.decodeIfPresent(String.self, forKey: .vadBackend) ?? "silero"
        longFormChunking = try container.decodeIfPresent(Bool.self, forKey: .longFormChunking) ?? true
        lazyStreamClose = try container.decodeIfPresent(Bool.self, forKey: .lazyStreamClose) ?? false
        airpodsMode = try container.decodeIfPresent(Bool.self, forKey: .airpodsMode) ?? false
        fillerWordRemovalEnabled = try container.decodeIfPresent(Bool.self, forKey: .fillerWordRemovalEnabled) ?? true
        appendTrailingSpace = try container.decodeIfPresent(Bool.self, forKey: .appendTrailingSpace) ?? false
        clipboardHandling = try container.decodeIfPresent(String.self, forKey: .clipboardHandling) ?? "dont_modify"
        pasteMethod = try container.decodeIfPresent(String.self, forKey: .pasteMethod) ?? "ctrl_v"
        historyLimit = try container.decodeIfPresent(Int.self, forKey: .historyLimit) ?? 5
        recordingRetentionPeriod = try container.decodeIfPresent(String.self, forKey: .recordingRetentionPeriod) ?? "preserve_limit"
        privacyModeRamOnly = try container.decodeIfPresent(Bool.self, forKey: .privacyModeRamOnly) ?? false
        redactSecretsBeforeLlm = try container.decodeIfPresent(Bool.self, forKey: .redactSecretsBeforeLlm) ?? true
        controlApiEnabled = try container.decodeIfPresent(Bool.self, forKey: .controlApiEnabled) ?? true
        controlApiPort = try container.decodeIfPresent(Int.self, forKey: .controlApiPort) ?? 18423
        hudRenderer = try container.decodeIfPresent(String.self, forKey: .hudRenderer) ?? "webview"
        lazyMainWindow = try container.decodeIfPresent(Bool.self, forKey: .lazyMainWindow) ?? false
        appProfilesEnabled = try container.decodeIfPresent(Bool.self, forKey: .appProfilesEnabled) ?? true
    }

    func provider(withId id: String) -> PostProcessProviderInfo? {
        postProcessProviders.first { $0.id == id }
    }
}

/// Arbitrary JSON value for nested `PATCH /v1/settings` merge patches
/// (`post_process_providers`, `post_process_api_keys`, `post_process_models`).
enum PhaseN3JSONValue: Encodable, Equatable, Sendable {
    case string(String)
    case bool(Bool)
    case int(Int)
    case double(Double)
    case array([PhaseN3JSONValue])
    case object([String: PhaseN3JSONValue])
    case null

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .string(let value): try container.encode(value)
        case .bool(let value): try container.encode(value)
        case .int(let value): try container.encode(value)
        case .double(let value): try container.encode(value)
        case .array(let values): try container.encode(values)
        case .object(let object): try container.encode(object)
        case .null: try container.encodeNil()
        }
    }
}

private struct PhaseN3DynamicKey: CodingKey {
    var stringValue: String
    var intValue: Int? { nil }

    init(_ string: String) { stringValue = string }
    init?(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { return nil }
}

/// JSON merge patch body for `PATCH /v1/settings`.
struct PhaseN3SettingsPatch: Encodable, Equatable, Sendable {
    private(set) var fields: [String: PhaseN3JSONValue]

    init(_ fields: [String: PhaseN3JSONValue] = [:]) {
        self.fields = fields
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: PhaseN3DynamicKey.self)
        for key in fields.keys.sorted() {
            guard let value = fields[key] else { continue }
            try container.encode(value, forKey: PhaseN3DynamicKey(key))
        }
    }
}

// MARK: - ControlApiClient Phase N3 endpoints

extension ControlApiClient {
    // Editor status
    func getEditorStatus() async throws -> NativeEditorStatus {
        try await phaseN3Get("/v1/editor/status")
    }

    // Prompts
    func getPrompts() async throws -> PromptsResponse {
        try await phaseN3Get("/v1/prompts")
    }

    func upsertPrompt(_ request: PromptUpsertRequest) async throws -> LLMPrompt {
        try await phaseN3Post("/v1/prompts", body: request)
    }

    func deletePrompt(id: String) async throws -> PromptsResponse {
        try await phaseN3Delete("/v1/prompts/\(ControlApiClient.phaseN3PathComponent(id))")
    }

    // Dictionary
    func getDictionary() async throws -> [String] {
        try await phaseN3Get("/v1/dictionary")
    }

    func updateDictionary(add: [String] = [], remove: [String] = []) async throws -> [String] {
        try await phaseN3Post(
            "/v1/dictionary",
            body: DictionaryUpdateRequest(add: add, remove: remove)
        )
    }

    // Replacements
    func getReplacements() async throws -> [ReplacementRule] {
        try await phaseN3Get("/v1/replacements")
    }

    func upsertReplacement(_ rule: ReplacementRule) async throws -> ReplacementRule {
        try await phaseN3Post("/v1/replacements", body: rule)
    }

    func deleteReplacement(id: String) async throws -> [ReplacementRule] {
        try await phaseN3Delete("/v1/replacements/\(ControlApiClient.phaseN3PathComponent(id))")
    }

    // Snippets
    func getSnippets() async throws -> [VoiceSnippet] {
        try await phaseN3Get("/v1/snippets")
    }

    func upsertSnippet(_ snippet: VoiceSnippet) async throws -> VoiceSnippet {
        try await phaseN3Post("/v1/snippets", body: snippet)
    }

    func deleteSnippet(id: String) async throws -> [VoiceSnippet] {
        try await phaseN3Delete("/v1/snippets/\(ControlApiClient.phaseN3PathComponent(id))")
    }

    // Profiles (`getProfiles()` already exists in ControlApiClient.swift)
    func upsertProfile(_ profile: AppProfile) async throws -> AppProfile {
        try await phaseN3Post("/v1/profiles", body: profile)
    }

    func createProfile(_ request: ProfileCreateRequest) async throws -> AppProfile {
        try await phaseN3Post("/v1/profiles", body: request)
    }

    func deleteProfile(id: String) async throws -> [AppProfile] {
        try await phaseN3Delete("/v1/profiles/\(ControlApiClient.phaseN3PathComponent(id))")
    }

    // Debug / About
    func openFolder(kind: OpenFolderKind) async throws -> OpenFolderResponse {
        try await phaseN3Post("/v1/ui/system/open-folder", body: OpenFolderRequest(kind: kind.rawValue))
    }

    func getLogTail(lines: Int = 200) async throws -> LogTailResponse {
        try await phaseN3Get("/v1/ui/logs/tail?lines=\(lines)")
    }

    func dismissNotices(source: String? = nil, code: String? = nil) async throws -> NoticeDismissResponse {
        try await phaseN3Post(
            "/v1/notices/dismiss",
            body: NoticeDismissRequest(source: source, code: code)
        )
    }

    func getStatusSnapshot() async throws -> StatusSnapshot {
        try await phaseN3Get("/v1/status")
    }

    // Settings
    func getPhaseN3Settings() async throws -> PhaseN3Settings {
        try await phaseN3Get("/v1/settings")
    }

    func patchPhaseN3Settings(_ patch: PhaseN3SettingsPatch) async throws -> PhaseN3Settings {
        try await phaseN3Patch("/v1/settings", body: patch)
    }

    // MARK: HTTP helpers (private in ControlApiClient.swift, file-scoped there)

    private static let phaseN3Session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 30
        config.timeoutIntervalForResource = 60
        config.waitsForConnectivity = false
        config.httpCookieAcceptPolicy = .never
        config.httpShouldSetCookies = false
        return URLSession(configuration: config)
    }()

    private static func phaseN3PathComponent(_ raw: String) -> String {
        var allowed = CharacterSet.urlPathAllowed
        allowed.remove(charactersIn: "/+&%")
        return raw.addingPercentEncoding(withAllowedCharacters: allowed) ?? raw
    }

    private func phaseN3Get<T: Decodable>(_ path: String) async throws -> T {
        try await phaseN3Send(method: "GET", path: path, body: nil)
    }

    private func phaseN3Post<Body: Encodable, T: Decodable>(_ path: String, body: Body) async throws -> T {
        let data = try HandyJSON.encoder.encode(body)
        return try await phaseN3Send(method: "POST", path: path, body: data)
    }

    private func phaseN3Patch<Body: Encodable, T: Decodable>(_ path: String, body: Body) async throws -> T {
        let data = try HandyJSON.encoder.encode(body)
        return try await phaseN3Send(method: "PATCH", path: path, body: data)
    }

    private func phaseN3Delete<T: Decodable>(_ path: String) async throws -> T {
        try await phaseN3Send(method: "DELETE", path: path, body: nil)
    }

    private func phaseN3Send<T: Decodable>(method: String, path: String, body: Data?) async throws -> T {
        do {
            return try await phaseN3Perform(method: method, path: path, body: body)
        } catch ControlApiError.unauthorized, ControlApiError.forbidden {
            _ = try? loadDiscovery()
            return try await phaseN3Perform(method: method, path: path, body: body)
        }
    }

    private func phaseN3Perform<T: Decodable>(method: String, path: String, body: Data?) async throws -> T {
        let info = try loadDiscovery()
        guard let base = URL(string: info.url) else {
            throw ControlApiError.invalidDiscovery
        }
        guard let url = URL(string: path, relativeTo: base)?.absoluteURL else {
            throw ControlApiError.invalidDiscovery
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.setValue("Bearer \(info.token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if let body {
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        let (data, response) = try await Self.phaseN3Session.data(for: request)
        guard let http = response as? HTTPURLResponse else {
            throw ControlApiError.invalidResponse
        }
        if http.statusCode == 401 { throw ControlApiError.unauthorized }
        if http.statusCode == 403 { throw ControlApiError.forbidden }
        guard (200..<300).contains(http.statusCode) else {
            let message = (try? HandyJSON.decoder.decode(ApiErrorBody.self, from: data))?.error
                ?? String(data: data, encoding: .utf8)
                ?? "HTTP \(http.statusCode)"
            throw ControlApiError.httpStatus(http.statusCode, message)
        }
        if T.self == OkResponse.self, data.isEmpty {
            return OkResponse(ok: true) as! T
        }
        do {
            return try HandyJSON.decoder.decode(T.self, from: data)
        } catch {
            throw ControlApiError.invalidResponse
        }
    }
}
