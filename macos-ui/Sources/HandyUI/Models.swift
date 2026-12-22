import Foundation

// MARK: - JSON helpers

enum HandyJSON {
    static let decoder = JSONDecoder()
    static let encoder = JSONEncoder()
}

// MARK: - Discovery (`ui_ipc.json`)

struct ControlDiscovery: Codable, Equatable, Sendable {
    var url: String
    var token: String
    var pid: Int32
    var version: String
}

/// Durable request from the backend to open the native main window. Survives
/// SSE reconnects until `POST /v1/ui/window-ack` clears the matching `id`.
struct WindowRequest: Codable, Equatable, Sendable, Identifiable {
    var id: UInt64
    var target: String
}

// MARK: - Event bus (`events.rs` + SSE `mic_level`)

/// Latest microphone meter sample. SSE `mic_level` includes `seq`; the
/// `UiEvent::MicLevel` variant does not.
struct MicLevel: Codable, Equatable, Sendable {
    var rms: Float
    var peak: Float
    var seq: UInt64

    init(rms: Float, peak: Float, seq: UInt64 = 0) {
        self.rms = rms
        self.peak = peak
        self.seq = seq
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        rms = try container.decode(Float.self, forKey: .rms)
        peak = try container.decode(Float.self, forKey: .peak)
        seq = try container.decodeIfPresent(UInt64.self, forKey: .seq) ?? 0
    }

    enum CodingKeys: String, CodingKey {
        case rms, peak, seq
    }
}

struct DictationContext: Codable, Equatable, Sendable {
    var postProcess: Bool
    var editor: Bool
    var local: Bool
    var translateToEnglish: Bool
    var startedAtMs: UInt64

    enum CodingKeys: String, CodingKey {
        case postProcess = "post_process"
        case editor, local
        case translateToEnglish = "translate_to_english"
        case startedAtMs = "started_at_ms"
    }
}

/// Authoritative UI projection. Field names match `events::UiSnapshot`.
struct UiSnapshot: Codable, Equatable, Sendable {
    var instanceId: String
    var revision: UInt64
    var generation: UInt64
    var phase: String
    var recordingBinding: String?
    var dictation: DictationContext?
    var profile: String?
    var lang: String?
    var overlayState: String?
    var partialText: String?
    var translated: String?
    var finalText: String?
    var original: String?
    var noticeCode: String?
    var noticeLevel: String?
    var noticeDetail: String?
    var noticeCleared: Bool
    var secureInput: Bool
    var ttsSpeaking: Bool
    var voiceActive: Bool
    var voiceMode: String
    var voicePaused: Bool
    var voiceSpeaking: Bool
    var voiceStatus: String?
    var hermesPendingCount: Int
    var hermesApprovalId: String?
    var hermesSummary: String?
    var pendingWindowRequest: WindowRequest?

    static func idle(instanceId: String = "") -> UiSnapshot {
        UiSnapshot(
            instanceId: instanceId,
            revision: 0,
            generation: 0,
            phase: "idle",
            profile: nil,
            lang: nil,
            overlayState: nil,
            partialText: nil,
            translated: nil,
            finalText: nil,
            original: nil,
            noticeCode: nil,
            noticeLevel: nil,
            noticeDetail: nil,
            noticeCleared: true,
            secureInput: false,
            ttsSpeaking: false,
            voiceActive: false,
            voiceMode: "off",
            voicePaused: false,
            voiceSpeaking: false,
            voiceStatus: nil,
            hermesPendingCount: 0,
            hermesApprovalId: nil,
            hermesSummary: nil,
            pendingWindowRequest: nil
        )
    }

    enum CodingKeys: String, CodingKey {
        case instanceId = "instance_id"
        case revision
        case generation
        case phase
        case recordingBinding = "recording_binding"
        case dictation
        case profile
        case lang
        case overlayState = "overlay_state"
        case partialText = "partial_text"
        case translated
        case finalText = "final_text"
        case original
        case noticeCode = "notice_code"
        case noticeLevel = "notice_level"
        case noticeDetail = "notice_detail"
        case noticeCleared = "notice_cleared"
        case secureInput = "secure_input"
        case ttsSpeaking = "tts_speaking"
        case voiceActive = "voice_active"
        case voiceMode = "voice_mode"
        case voicePaused = "voice_paused"
        case voiceSpeaking = "voice_speaking"
        case voiceStatus = "voice_status"
        case hermesPendingCount = "hermes_pending_count"
        case hermesApprovalId = "hermes_approval_id"
        case hermesSummary = "hermes_summary"
        case pendingWindowRequest = "pending_window_request"
    }
}

/// Tagged UI events. Serialized as `{ "type": "<snake_case>", ... }`.
enum UiEvent: Equatable, Sendable {
    case snapshot(UiSnapshot)
    case phase(phase: String, profile: String?, lang: String?, overlayState: String?)
    case micLevel(rms: Float, peak: Float)
    case partialText(text: String, translated: String?)
    case finalText(text: String, original: String?)
    case notice(code: String, level: String, detail: String?, cleared: Bool)
    case secureInput(active: Bool)
    case ttsState(speaking: Bool)
    case voiceState(active: Bool, mode: String, paused: Bool, speaking: Bool, status: String?)
    case hermesApproval(pendingCount: Int, approvalId: String?, summary: String?)
    case settingsChanged
    case openWindow(id: UInt64, target: String)
    case historyChanged(id: Int64?, deleted: [Int64])
    case noticesChanged
    case voiceUiChanged
    case voiceDraft(id: UInt64, text: String)
    case modelStateChanged
    case modelDownloadProgress(modelId: String, progress: Float, status: String)

    var typeName: String {
        switch self {
        case .snapshot: return "snapshot"
        case .phase: return "phase"
        case .micLevel: return "mic_level"
        case .partialText: return "partial_text"
        case .finalText: return "final_text"
        case .notice: return "notice"
        case .secureInput: return "secure_input"
        case .ttsState: return "tts_state"
        case .voiceState: return "voice_state"
        case .hermesApproval: return "hermes_approval"
        case .settingsChanged: return "settings_changed"
        case .openWindow: return "open_window"
        case .historyChanged: return "history_changed"
        case .noticesChanged: return "notices_changed"
        case .voiceUiChanged: return "voice_ui_changed"
        case .voiceDraft: return "voice_draft"
        case .modelStateChanged: return "model_state_changed"
        case .modelDownloadProgress: return "model_download_progress"
        }
    }
}

extension UiEvent: Codable {
    private enum CodingKeys: String, CodingKey {
        case type
        case phase
        case profile
        case lang
        case overlayState = "overlay_state"
        case rms
        case peak
        case text
        case translated
        case original
        case code
        case level
        case detail
        case cleared
        case active
        case speaking
        case mode
        case paused
        case status
        case pendingCount = "pending_count"
        case approvalId = "approval_id"
        case summary
        case id
        case deleted
        case target
        case modelId = "model_id"
        case progress
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let type = try container.decode(String.self, forKey: .type)
        switch type {
        case "snapshot":
            self = .snapshot(try UiSnapshot(from: decoder))
        case "phase":
            self = .phase(
                phase: try container.decode(String.self, forKey: .phase),
                profile: try container.decodeIfPresent(String.self, forKey: .profile),
                lang: try container.decodeIfPresent(String.self, forKey: .lang),
                overlayState: try container.decodeIfPresent(String.self, forKey: .overlayState)
            )
        case "mic_level":
            self = .micLevel(
                rms: try container.decode(Float.self, forKey: .rms),
                peak: try container.decode(Float.self, forKey: .peak)
            )
        case "partial_text":
            self = .partialText(
                text: try container.decode(String.self, forKey: .text),
                translated: try container.decodeIfPresent(String.self, forKey: .translated)
            )
        case "final_text":
            self = .finalText(
                text: try container.decode(String.self, forKey: .text),
                original: try container.decodeIfPresent(String.self, forKey: .original)
            )
        case "notice":
            self = .notice(
                code: try container.decode(String.self, forKey: .code),
                level: try container.decode(String.self, forKey: .level),
                detail: try container.decodeIfPresent(String.self, forKey: .detail),
                cleared: try container.decode(Bool.self, forKey: .cleared)
            )
        case "secure_input":
            self = .secureInput(active: try container.decode(Bool.self, forKey: .active))
        case "tts_state":
            self = .ttsState(speaking: try container.decode(Bool.self, forKey: .speaking))
        case "voice_state":
            self = .voiceState(
                active: try container.decode(Bool.self, forKey: .active),
                mode: try container.decode(String.self, forKey: .mode),
                paused: try container.decode(Bool.self, forKey: .paused),
                speaking: try container.decode(Bool.self, forKey: .speaking),
                status: try container.decodeIfPresent(String.self, forKey: .status)
            )
        case "hermes_approval":
            self = .hermesApproval(
                pendingCount: try container.decode(Int.self, forKey: .pendingCount),
                approvalId: try container.decodeIfPresent(String.self, forKey: .approvalId),
                summary: try container.decodeIfPresent(String.self, forKey: .summary)
            )
        case "settings_changed":
            self = .settingsChanged
        case "open_window":
            self = .openWindow(
                id: try container.decode(UInt64.self, forKey: .id),
                target: try container.decode(String.self, forKey: .target)
            )
        case "history_changed":
            self = .historyChanged(
                id: try container.decodeIfPresent(Int64.self, forKey: .id),
                deleted: try container.decodeIfPresent([Int64].self, forKey: .deleted) ?? []
            )
        case "notices_changed":
            self = .noticesChanged
        case "voice_ui_changed":
            self = .voiceUiChanged
        case "voice_draft":
            self = .voiceDraft(id: try container.decode(UInt64.self, forKey: .id),
                               text: try container.decode(String.self, forKey: .text))
        case "model_state_changed":
            self = .modelStateChanged
        case "model_download_progress":
            self = .modelDownloadProgress(
                modelId: try container.decode(String.self, forKey: .modelId),
                progress: try container.decode(Float.self, forKey: .progress),
                status: try container.decode(String.self, forKey: .status)
            )
        default:
            throw DecodingError.dataCorruptedError(
                forKey: .type,
                in: container,
                debugDescription: "Unknown UiEvent type \(type)"
            )
        }
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(typeName, forKey: .type)
        switch self {
        case .snapshot(let snapshot):
            try snapshot.encode(to: encoder)
            try container.encode("snapshot", forKey: .type)
        case .phase(let phase, let profile, let lang, let overlayState):
            try container.encode(phase, forKey: .phase)
            try container.encodeIfPresent(profile, forKey: .profile)
            try container.encodeIfPresent(lang, forKey: .lang)
            try container.encodeIfPresent(overlayState, forKey: .overlayState)
        case .micLevel(let rms, let peak):
            try container.encode(rms, forKey: .rms)
            try container.encode(peak, forKey: .peak)
        case .partialText(let text, let translated):
            try container.encode(text, forKey: .text)
            try container.encodeIfPresent(translated, forKey: .translated)
        case .finalText(let text, let original):
            try container.encode(text, forKey: .text)
            try container.encodeIfPresent(original, forKey: .original)
        case .notice(let code, let level, let detail, let cleared):
            try container.encode(code, forKey: .code)
            try container.encode(level, forKey: .level)
            try container.encodeIfPresent(detail, forKey: .detail)
            try container.encode(cleared, forKey: .cleared)
        case .secureInput(let active):
            try container.encode(active, forKey: .active)
        case .ttsState(let speaking):
            try container.encode(speaking, forKey: .speaking)
        case .voiceState(let active, let mode, let paused, let speaking, let status):
            try container.encode(active, forKey: .active)
            try container.encode(mode, forKey: .mode)
            try container.encode(paused, forKey: .paused)
            try container.encode(speaking, forKey: .speaking)
            try container.encodeIfPresent(status, forKey: .status)
        case .hermesApproval(let pendingCount, let approvalId, let summary):
            try container.encode(pendingCount, forKey: .pendingCount)
            try container.encodeIfPresent(approvalId, forKey: .approvalId)
            try container.encodeIfPresent(summary, forKey: .summary)
        case .settingsChanged:
            break
        case .openWindow(let id, let target):
            try container.encode(id, forKey: .id)
            try container.encode(target, forKey: .target)
        case .voiceDraft(let id, let text):
            try container.encode(id, forKey: .id)
            try container.encode(text, forKey: .text)
        case .historyChanged(let id, let deleted):
            try container.encodeIfPresent(id, forKey: .id)
            if !deleted.isEmpty { try container.encode(deleted, forKey: .deleted) }
        case .noticesChanged, .voiceUiChanged, .modelStateChanged:
            break
        case .modelDownloadProgress(let modelId, let progress, let status):
            try container.encode(modelId, forKey: .modelId)
            try container.encode(progress, forKey: .progress)
            try container.encode(status, forKey: .status)
        }
    }
}

/// Broadcast payload. Subscribers discard `revision <= snapshot.revision`.
struct UiEventEnvelope: Codable, Equatable, Sendable {
    var instanceId: String
    var revision: UInt64
    var generation: UInt64
    var event: UiEvent

    enum CodingKeys: String, CodingKey {
        case instanceId = "instance_id"
        case revision
        case generation
        case event
    }
}

/// SSE frames from `GET /v1/events`. Snapshot/phase/etc. are envelopes;
/// `mic_level` is a bare `{ rms, peak, seq }` payload.
enum SsePayload: Equatable, Sendable {
    case envelope(UiEventEnvelope)
    case micLevel(MicLevel)
}

// MARK: - REST payloads

struct ModelLoadStatus: Codable, Equatable, Sendable {
    var isLoaded: Bool
    var currentModel: String?

    enum CodingKeys: String, CodingKey {
        case isLoaded = "is_loaded"
        case currentModel = "current_model"
    }
}

struct StatusResponse: Codable, Equatable, Sendable {
    var version: String
    var isRecording: Bool
    var modelLoadStatus: ModelLoadStatus?
    var selectedModel: String
    var selectedLanguage: String?
    var selectedMicrophone: String?
    var postProcessEnabled: Bool
    var postProcessProviderId: String?
    var postProcessPaused: Bool?
    var availableMicrophones: [AudioDeviceInfo]?

    enum CodingKeys: String, CodingKey {
        case version
        case isRecording = "is_recording"
        case modelLoadStatus = "model_load_status"
        case selectedModel = "selected_model"
        case selectedLanguage = "selected_language"
        case selectedMicrophone = "selected_microphone"
        case postProcessEnabled = "post_process_enabled"
        case postProcessProviderId = "post_process_provider_id"
        case postProcessPaused = "post_process_paused"
        case availableMicrophones = "available_microphones"
    }
}

struct ModelInfo: Codable, Equatable, Sendable, Identifiable {
    var id: String
    var name: String
    var description: String
    var filename: String
    var sizeMb: UInt64
    var isDownloaded: Bool
    var isDownloading: Bool
    var partialSize: UInt64
    var accuracyScore: Float
    var speedScore: Float
    var supportsTranslation: Bool
    var isRecommended: Bool
    var supportedLanguages: [String]
    var supportsLanguageSelection: Bool
    var isCustom: Bool
    var supportsStreaming: Bool
    var supportsLanguageDetection: Bool

    enum CodingKeys: String, CodingKey {
        case id, name, description, filename
        case sizeMb = "size_mb"
        case isDownloaded = "is_downloaded"
        case isDownloading = "is_downloading"
        case partialSize = "partial_size"
        case accuracyScore = "accuracy_score"
        case speedScore = "speed_score"
        case supportsTranslation = "supports_translation"
        case isRecommended = "is_recommended"
        case supportedLanguages = "supported_languages"
        case supportsLanguageSelection = "supports_language_selection"
        case isCustom = "is_custom"
        case supportsStreaming = "supports_streaming"
        case supportsLanguageDetection = "supports_language_detection"
    }
}

struct AppProfile: Codable, Equatable, Sendable, Identifiable {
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
    var selectedModel: String?
    var postProcessProviderId: String?
    var formattingPrompt: String?
    var privacyModeRamOnly: Bool?
    var redactSecretsBeforeLlm: Bool?
    var contextAwarePostProcessing: Bool?
    var includeRecentHistoryContext: Bool?
    var voiceCommandsEnabled: Bool?

    enum CodingKeys: String, CodingKey {
        case id, name, enabled
        case appBundleIds = "app_bundle_ids"
        case appNamePatterns = "app_name_patterns"
        case selectedLanguage = "selected_language"
        case postProcessEnabled = "post_process_enabled"
        case postProcessPromptId = "post_process_prompt_id"
        case customWords = "custom_words"
        case autoSubmit = "auto_submit"
        case selectedModel = "selected_model"
        case postProcessProviderId = "post_process_provider_id"
        case formattingPrompt = "formatting_prompt"
        case privacyModeRamOnly = "privacy_mode_ram_only"
        case redactSecretsBeforeLlm = "redact_secrets_before_llm"
        case contextAwarePostProcessing = "context_aware_post_processing"
        case includeRecentHistoryContext = "include_recent_history_context"
        case voiceCommandsEnabled = "voice_commands_enabled"
    }

    init(id: String, name: String, appBundleIds: [String] = [], appNamePatterns: [String] = []) {
        self.id = id
        self.name = name
        self.enabled = true
        self.appBundleIds = appBundleIds
        self.appNamePatterns = appNamePatterns
        self.customWords = []
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        name = try container.decode(String.self, forKey: .name)
        enabled = try container.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        appBundleIds = try container.decodeIfPresent([String].self, forKey: .appBundleIds) ?? []
        appNamePatterns = try container.decodeIfPresent([String].self, forKey: .appNamePatterns) ?? []
        selectedLanguage = try container.decodeIfPresent(String.self, forKey: .selectedLanguage)
        postProcessEnabled = try container.decodeIfPresent(Bool.self, forKey: .postProcessEnabled)
        postProcessPromptId = try container.decodeIfPresent(String.self, forKey: .postProcessPromptId)
        customWords = try container.decodeIfPresent([String].self, forKey: .customWords) ?? []
        autoSubmit = try container.decodeIfPresent(Bool.self, forKey: .autoSubmit)
        selectedModel = try container.decodeIfPresent(String.self, forKey: .selectedModel)
        postProcessProviderId = try container.decodeIfPresent(String.self, forKey: .postProcessProviderId)
        formattingPrompt = try container.decodeIfPresent(String.self, forKey: .formattingPrompt)
        privacyModeRamOnly = try container.decodeIfPresent(Bool.self, forKey: .privacyModeRamOnly)
        redactSecretsBeforeLlm = try container.decodeIfPresent(Bool.self, forKey: .redactSecretsBeforeLlm)
        contextAwarePostProcessing = try container.decodeIfPresent(Bool.self, forKey: .contextAwarePostProcessing)
        includeRecentHistoryContext = try container.decodeIfPresent(Bool.self, forKey: .includeRecentHistoryContext)
        voiceCommandsEnabled = try container.decodeIfPresent(Bool.self, forKey: .voiceCommandsEnabled)
    }
}

struct HistoryEntry: Codable, Equatable, Sendable, Identifiable {
    var id: Int64
    var fileName: String
    var timestamp: Int64
    var saved: Bool
    var title: String
    var transcriptionText: String
    var postProcessedText: String?
    var postProcessPrompt: String?
    var postProcessRequested: Bool
    var sourceName: String?
    var language: String?
    var languageSource: String?
    var hasTimedSegments: Bool?
    var audioPending: Bool?
    var jobOutcome: HistoryJobStatus?

    var displayText: String {
        if let processed = postProcessedText, !processed.isEmpty {
            return processed
        }
        return transcriptionText
    }

    enum CodingKeys: String, CodingKey {
        case id
        case fileName = "file_name"
        case timestamp
        case saved
        case title
        case transcriptionText = "transcription_text"
        case postProcessedText = "post_processed_text"
        case postProcessPrompt = "post_process_prompt"
        case postProcessRequested = "post_process_requested"
        case sourceName = "source_name"
        case language
        case languageSource = "language_source"
        case hasTimedSegments = "has_timed_segments"
        case audioPending = "audio_pending"
        case jobOutcome = "job_outcome"
    }
}

struct HistoryTimedSegment: Codable, Equatable, Sendable {
    var startMs: Int64
    var endMs: Int64
    var text: String

    enum CodingKeys: String, CodingKey {
        case startMs = "start_ms"
        case endMs = "end_ms"
        case text
    }
}

struct HistoryJobStatus: Codable, Equatable, Sendable {
    var state: String
    var percent: Int?
    var error: String?
}

struct HistoryJob: Decodable, Sendable {
    var entryId: Int64
    var status: HistoryJobStatus

    enum CodingKeys: String, CodingKey {
        case entryId = "entry_id"
        case status
    }
}

struct HistoryBatchImport: Decodable, Sendable {
    struct Failure: Decodable, Sendable {
        var path: String
        var error: String
    }

    var queued: Int
    var failures: [Failure]
}

struct HistoryPage: Codable, Equatable, Sendable {
    var entries: [HistoryEntry]
    var hasMore: Bool
    var nextCursor: Int64?

    enum CodingKeys: String, CodingKey {
        case entries
        case hasMore = "has_more"
        case nextCursor = "next_cursor"
    }
}

/// Overlay placement from `GET /v1/settings`. Missing or unknown values
/// default to `"top"` so external-monitor HUDs sit under the menu bar.
enum OverlayPlacement: String, Equatable, Sendable {
    case top
    case bottom

    static func parse(_ raw: String?) -> OverlayPlacement {
        raw == "bottom" ? .bottom : .top
    }
}

/// Human-readable overlay titles for `NoticeCode` values from `notices.rs`.
enum NoticeTitles {
    static func title(for code: String?, language: AppLanguage = .en) -> String {
        L10n(language: language)(englishTitle(for: code))
    }

    private static func englishTitle(for code: String?) -> String {
        switch code {
        case "TranscriptionFailed": return "Transcription Failed"
        case "PasteFailed": return "Failed to Paste Text"
        case "PasteCopied": return "Text Copied for Manual Paste"
        case "ReeditUnavailable": return "No Recent Dictation"
        case "VoiceCommandUnavailable": return "Voice Command Unavailable"
        case "PasteBlockedElevated": return "Can't Paste into Admin Apps"
        case "NoMicrophone": return "No Microphone Found"
        case "MicrophoneSilent": return "Microphone Is Silent"
        case "MicPermissionDenied": return "Microphone Access Denied"
        case "RecordingFailed": return "Failed to Start Recording"
        case "ModelLoadFailed": return "Failed to Load Model"
        case "NoModelSelected": return "No Model Selected"
        case "PostProcessFailed": return "Pasted Without Post-Processing"
        case "FileTranscriptionFailed": return "File Transcription Failed"
        case "MeetingSpeakersFailed": return "Speaker Detection Failed"
        case "MeetingNotesFailed": return "Meeting Notes Failed"
        case "FilePostProcessFailed": return "Transcribed Without Post-Processing"
        case let value? where !value.isEmpty:
            return value.replacingOccurrences(
                of: "([a-z])([A-Z])",
                with: "$1 $2",
                options: .regularExpression
            )
        default:
            return "Notice"
        }
    }
}

/// Subset of `GET /v1/settings` used by the menu bar, HUD, and native main
/// window. Extra keys are ignored.
struct SettingsPayload: Codable, Equatable, Sendable {
    var appLanguage: String?
    var debugMode: Bool?
    var theme: String?
    var voiceHermesMode: String?
    var selectedModel: String?
    var selectedLanguage: String?
    var postProcessEnabled: Bool?
    var appProfilesEnabled: Bool?
    var appProfiles: [AppProfile]?
    var overlayPosition: String?
    var overlayStyle: String?
    var selectedMicrophone: String?
    var selectedOutputDevice: String?
    var clamshellMicrophone: String?
    var alwaysOnMicrophone: Bool?
    var muteWhileRecording: Bool?
    var audioFeedback: Bool?
    var translateToEnglish: Bool?
    var nativeEditorEnabled: Bool?
    var nativeEditorTranslationEnabled: Bool?
    var shortcutActivation: String?
    var autoSubmit: Bool?
    var startHidden: Bool?
    var autostartEnabled: Bool?
    var showTrayIcon: Bool?
    var privacyModeRamOnly: Bool?
    var bindings: [String: ShortcutBindingInfo]?

    enum CodingKeys: String, CodingKey {
        case selectedModel = "selected_model"
        case selectedLanguage = "selected_language"
        case postProcessEnabled = "post_process_enabled"
        case appProfilesEnabled = "app_profiles_enabled"
        case appProfiles = "app_profiles"
        case overlayPosition = "overlay_position"
        case overlayStyle = "overlay_style"
        case appLanguage = "app_language"
        case debugMode = "debug_mode"
        case theme
        case voiceHermesMode = "voice_hermes_mode"
        case selectedMicrophone = "selected_microphone"
        case selectedOutputDevice = "selected_output_device"
        case clamshellMicrophone = "clamshell_microphone"
        case alwaysOnMicrophone = "always_on_microphone"
        case muteWhileRecording = "mute_while_recording"
        case audioFeedback = "audio_feedback"
        case translateToEnglish = "translate_to_english"
        case nativeEditorEnabled = "native_editor_enabled"
        case nativeEditorTranslationEnabled = "native_editor_translation_enabled"
        case shortcutActivation = "shortcut_activation"
        case autoSubmit = "auto_submit"
        case startHidden = "start_hidden"
        case autostartEnabled = "autostart_enabled"
        case showTrayIcon = "show_tray_icon"
        case privacyModeRamOnly = "privacy_mode_ram_only"
        case bindings
    }
}

/// Dictation HUD visibility from `GET /v1/settings`. Missing or unknown values
/// default to `"live"` so the overlay stays visible until settings say `"none"`.
enum OverlayStyleSetting {
    static let `default` = "live"

    static func parse(_ raw: String?) -> String {
        guard let raw, !raw.isEmpty else { return `default` }
        return raw
    }

    static func hidesDictationHud(_ raw: String) -> Bool {
        raw == "none"
    }
}

struct OpenWindowRequest: Codable, Equatable, Sendable {
    var target: String?
}

struct OpenWindowResponse: Codable, Equatable, Sendable {
    var ok: Bool
    var target: String
}

struct ToggleRequest: Codable, Equatable, Sendable {
    var mode: String?
    var postProcess: Bool?

    enum CodingKeys: String, CodingKey {
        case mode
        case postProcess = "post_process"
    }
}

struct ToggleResponse: Codable, Equatable, Sendable {
    var queued: Bool
}

struct OkResponse: Codable, Equatable, Sendable {
    var ok: Bool
}

struct SelectModelRequest: Codable, Equatable, Sendable {
    var modelId: String

    enum CodingKeys: String, CodingKey {
        case modelId = "model_id"
    }
}

struct SelectModelResponse: Codable, Equatable, Sendable {
    var selectedModel: String

    enum CodingKeys: String, CodingKey {
        case selectedModel = "selected_model"
    }
}

/// A single JSON value inside a settings merge patch. `.null` clears an
/// optional device field (Rust treats `null` as "default").
enum SettingsPatchValue: Encodable, Equatable, Sendable {
    case string(String)
    case bool(Bool)
    case int(Int)
    case double(Double)
    case null

    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .string(let value): try container.encode(value)
        case .bool(let value): try container.encode(value)
        case .int(let value): try container.encode(value)
        case .double(let value): try container.encode(value)
        case .null: try container.encodeNil()
        }
    }

    var stringValue: String? {
        if case .string(let value) = self { return value }
        return nil
    }

    var boolValue: Bool? {
        if case .bool(let value) = self { return value }
        return nil
    }
}

private struct SettingsDynamicKey: CodingKey {
    var stringValue: String
    var intValue: Int? { nil }

    init(_ string: String) { stringValue = string }
    init?(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { return nil }
}

/// JSON merge patch for `PATCH /v1/settings`. Backed by a dictionary so
/// explicit `null` values are serialized instead of being omitted.
struct SettingsPatch: Encodable, Equatable, Sendable {
    private(set) var fields: [String: SettingsPatchValue]

    init(_ fields: [String: SettingsPatchValue] = [:]) {
        self.fields = fields
    }

    init(postProcessEnabled: Bool) {
        self.fields = ["post_process_enabled": .bool(postProcessEnabled)]
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: SettingsDynamicKey.self)
        for key in fields.keys.sorted() {
            guard let value = fields[key] else { continue }
            try container.encode(value, forKey: SettingsDynamicKey(key))
        }
    }

    /// Optimistically apply the patch to a cached payload so controls do not
    /// flicker while the PATCH request is in flight.
    func applying(to current: SettingsPayload) -> SettingsPayload {
        var next = current
        for (key, value) in fields {
            switch key {
            case "selected_model":
                next.selectedModel = value.stringValue
            case "selected_language":
                next.selectedLanguage = value.stringValue
            case "post_process_enabled":
                next.postProcessEnabled = value.boolValue
            case "overlay_position":
                next.overlayPosition = value.stringValue
            case "overlay_style":
                next.overlayStyle = value.stringValue
            case "app_language": next.appLanguage = value.stringValue
            case "theme": next.theme = value.stringValue
            case "debug_mode": next.debugMode = value.boolValue
            case "selected_microphone":
                next.selectedMicrophone = value.stringValue
            case "selected_output_device":
                next.selectedOutputDevice = value.stringValue
            case "clamshell_microphone":
                next.clamshellMicrophone = value.stringValue
            case "always_on_microphone":
                next.alwaysOnMicrophone = value.boolValue
            case "mute_while_recording":
                next.muteWhileRecording = value.boolValue
            case "audio_feedback":
                next.audioFeedback = value.boolValue
            case "translate_to_english":
                next.translateToEnglish = value.boolValue
            case "native_editor_enabled":
                next.nativeEditorEnabled = value.boolValue
            case "native_editor_translation_enabled":
                next.nativeEditorTranslationEnabled = value.boolValue
            case "shortcut_activation":
                next.shortcutActivation = value.stringValue
            case "auto_submit":
                next.autoSubmit = value.boolValue
            case "start_hidden":
                next.startHidden = value.boolValue
            case "autostart_enabled":
                next.autostartEnabled = value.boolValue
            case "show_tray_icon":
                next.showTrayIcon = value.boolValue
            default:
                break
            }
        }
        return next
    }
}

/// `POST /v1/voice/convo/pause` and `/resume` return `ConversationStatus`.
struct ConversationStatus: Codable, Equatable, Sendable {
    var state: String
    var mode: String
    var active: Bool
    var hermesMode: String?
    var hermesConnected: Bool?
    var epoch: UInt64?
    var turnCount: Int?
    var providerId: String?
    var model: String?
    var t3ThreadId: String?
    var planPath: String?
    var lastError: String?

    enum CodingKeys: String, CodingKey {
        case state, mode, active, epoch, model
        case hermesMode = "hermes_mode"
        case hermesConnected = "hermes_connected"
        case turnCount = "turn_count"
        case providerId = "provider_id"
        case t3ThreadId = "t3_thread_id"
        case planPath = "plan_path"
        case lastError = "last_error"
    }
}

struct ApiErrorBody: Codable, Equatable, Sendable {
    var error: String
}

/// `GET /v1/active-app`: frontmost app plus the matched profile, honoring
/// the global profiles-enabled setting.
struct ActiveAppResponse: Codable, Equatable, Sendable {
    var bundleId: String?
    var appName: String?
    var matchedProfileId: String?

    enum CodingKeys: String, CodingKey {
        case bundleId = "bundle_id"
        case appName = "app_name"
        case matchedProfileId = "matched_profile_id"
    }
}

// MARK: - Native main window payloads

/// Distinct picker selection for audio devices so the system default never
/// collides with a physical device name (e.g. a device literally named `"Default"`
/// or containing leading/trailing whitespace).
enum AudioDeviceSelection: Hashable, Sendable {
    case systemDefault
    case named(String)

    var patchValue: SettingsPatchValue {
        switch self {
        case .systemDefault: .null
        case .named(let name): .string(name)
        }
    }

    static func resolve(_ stored: String?, in devices: [AudioDeviceInfo]?) -> Self {
        guard let stored, !stored.isEmpty else { return .systemDefault }
        let nonDefault = (devices ?? []).filter { $0.index != "default" }
        if let exact = nonDefault.first(where: { $0.name == stored }) {
            return .named(exact.name)
        }
        // Migrate legacy persisted picker indices / CoreAudio UIDs back to names.
        if let byIndex = nonDefault.first(where: { $0.index == stored }) {
            return .named(byIndex.name)
        }
        if stored == "default" {
            return .systemDefault
        }
        return .named(stored)
    }
}

struct AudioDeviceInfo: Codable, Equatable, Sendable, Identifiable {
    var index: String
    var name: String
    var isDefault: Bool

    var id: String { index }

    var selection: AudioDeviceSelection {
        index == "default" ? .systemDefault : .named(name)
    }

    enum CodingKeys: String, CodingKey {
        case index
        case name
        case isDefault = "is_default"
    }
}

struct AudioDevicesResponse: Codable, Equatable, Sendable {
    var microphones: [AudioDeviceInfo]
    var outputDevices: [AudioDeviceInfo]
    var selectedMicrophone: String
    var selectedOutputDevice: String
    var clamshellMicrophone: String
    var selectedChannel: UInt16?
    var channels: UInt16?

    enum CodingKeys: String, CodingKey {
        case microphones
        case outputDevices = "output_devices"
        case selectedMicrophone = "selected_microphone"
        case selectedOutputDevice = "selected_output_device"
        case clamshellMicrophone = "clamshell_microphone"
        case selectedChannel = "selected_channel"
        case channels
    }

    init(
        microphones: [AudioDeviceInfo] = [],
        outputDevices: [AudioDeviceInfo] = [],
        selectedMicrophone: String = "default",
        selectedOutputDevice: String = "default",
        clamshellMicrophone: String = "default",
        selectedChannel: UInt16? = nil,
        channels: UInt16? = nil
    ) {
        self.microphones = microphones
        self.outputDevices = outputDevices
        self.selectedMicrophone = selectedMicrophone
        self.selectedOutputDevice = selectedOutputDevice
        self.clamshellMicrophone = clamshellMicrophone
        self.selectedChannel = selectedChannel
        self.channels = channels
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        microphones = try container.decodeIfPresent([AudioDeviceInfo].self, forKey: .microphones) ?? []
        outputDevices = try container.decodeIfPresent([AudioDeviceInfo].self, forKey: .outputDevices) ?? []
        selectedMicrophone = try container.decodeIfPresent(String.self, forKey: .selectedMicrophone) ?? "default"
        selectedOutputDevice = try container.decodeIfPresent(String.self, forKey: .selectedOutputDevice) ?? "default"
        clamshellMicrophone = try container.decodeIfPresent(String.self, forKey: .clamshellMicrophone) ?? "default"
        selectedChannel = try container.decodeIfPresent(UInt16.self, forKey: .selectedChannel)
        channels = try container.decodeIfPresent(UInt16.self, forKey: .channels)
    }
}

struct TestSoundRequest: Codable, Equatable, Sendable {
    var kind: String
}

struct HistorySaveRequest: Codable, Equatable, Sendable {
    var saved: Bool
}

struct HistorySaveResponse: Codable, Equatable, Sendable {
    var id: Int64
    var saved: Bool
}

struct HistoryAudioPathResponse: Codable, Equatable, Sendable {
    var path: String
}

struct DownloadModelResponse: Codable, Equatable, Sendable {
    var modelId: String
    var queued: Bool

    enum CodingKeys: String, CodingKey {
        case modelId = "model_id"
        case queued
    }
}

struct ShortcutBindingInfo: Codable, Equatable, Sendable, Identifiable {
    var id: String
    var name: String
    var description: String
    var defaultBinding: String
    var currentBinding: String

    enum CodingKeys: String, CodingKey {
        case id
        case name
        case description
        case defaultBinding = "default_binding"
        case currentBinding = "current_binding"
    }
}

struct BindingResponse: Codable, Equatable, Sendable {
    var success: Bool
    var binding: ShortcutBindingInfo?
    var error: String?
}

struct ShortcutChangeRequest: Codable, Equatable, Sendable {
    var id: String
    var binding: String
}

struct ShortcutIdRequest: Codable, Equatable, Sendable {
    var id: String
}

struct ShortcutSuspendRequest: Codable, Equatable, Sendable {
    var id: String
    var timeoutSecs: UInt64?

    enum CodingKeys: String, CodingKey {
        case id
        case timeoutSecs = "timeout_secs"
    }
}

struct WindowAckRequest: Codable, Equatable, Sendable {
    var id: UInt64
}

struct WindowAckResponse: Codable, Equatable, Sendable {
    var ok: Bool
    var cleared: Bool?
    var id: UInt64?
}
