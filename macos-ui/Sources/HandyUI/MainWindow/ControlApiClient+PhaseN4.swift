import Foundation

// MARK: - Voice UI state (`GET /v1/voice/ui-state`)

/// Matches `commands::voice::VoiceApprovalDto`.
struct VoiceApprovalDto: Codable, Equatable, Sendable {
    var description: String
    var command: String?
    var choices: [String]
    var requestId: String?

    enum CodingKeys: String, CodingKey {
        case description
        case command
        case choices
        case requestId = "request_id"
    }

    init(
        description: String,
        command: String? = nil,
        choices: [String] = ["once", "deny"],
        requestId: String? = nil
    ) {
        self.description = description
        self.command = command
        self.choices = choices
        self.requestId = requestId
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        description = try container.decodeIfPresent(String.self, forKey: .description) ?? ""
        command = try container.decodeIfPresent(String.self, forKey: .command)
        choices = try container.decodeIfPresent([String].self, forKey: .choices) ?? ["once", "deny"]
        requestId = try container.decodeIfPresent(String.self, forKey: .requestId)
    }
}

/// Matches `commands::voice::VoiceTaskDto`.
struct VoiceTaskDto: Codable, Equatable, Sendable, Identifiable {
    var taskId: String
    var label: String
    var childThreadId: String?
    var workState: String
    var summary: String?
    var announced: Bool
    var progress: String?
    var pendingApproval: VoiceApprovalDto?

    var id: String { taskId }

    enum CodingKeys: String, CodingKey {
        case taskId = "task_id"
        case label
        case childThreadId = "child_thread_id"
        case workState = "work_state"
        case summary
        case announced
        case progress
        case pendingApproval = "pending_approval"
    }

    init(
        taskId: String,
        label: String,
        childThreadId: String? = nil,
        workState: String,
        summary: String? = nil,
        announced: Bool = false,
        progress: String? = nil,
        pendingApproval: VoiceApprovalDto? = nil
    ) {
        self.taskId = taskId
        self.label = label
        self.childThreadId = childThreadId
        self.workState = workState
        self.summary = summary
        self.announced = announced
        self.progress = progress
        self.pendingApproval = pendingApproval
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        taskId = try container.decode(String.self, forKey: .taskId)
        label = try container.decodeIfPresent(String.self, forKey: .label) ?? ""
        childThreadId = try container.decodeIfPresent(String.self, forKey: .childThreadId)
        workState = try container.decodeIfPresent(String.self, forKey: .workState) ?? ""
        summary = try container.decodeIfPresent(String.self, forKey: .summary)
        announced = try container.decodeIfPresent(Bool.self, forKey: .announced) ?? false
        progress = try container.decodeIfPresent(String.self, forKey: .progress)
        pendingApproval = try container.decodeIfPresent(VoiceApprovalDto.self, forKey: .pendingApproval)
    }
}

/// Matches `commands::voice::VoiceDiagramDto`.
struct VoiceDiagramDto: Codable, Equatable, Sendable, Identifiable {
    var id: String
    var title: String
    var mermaid: String
    var updatedAtMs: Int64

    enum CodingKeys: String, CodingKey {
        case id
        case title
        case mermaid
        case updatedAtMs = "updated_at_ms"
    }
}

/// Matches `commands::voice::VoiceTranscriptItemDto`.
struct VoiceTranscriptItemDto: Codable, Equatable, Sendable, Identifiable {
    var id: UInt64
    var role: String
    var content: String
    var interrupted: Bool
    var toolsUsed: [String]
    var timestampMs: Int64

    var isUser: Bool { role == "user" }

    enum CodingKeys: String, CodingKey {
        case id
        case role
        case content
        case interrupted
        case toolsUsed = "tools_used"
        case timestampMs = "timestamp_ms"
    }

    init(
        id: UInt64,
        role: String,
        content: String,
        interrupted: Bool = false,
        toolsUsed: [String] = [],
        timestampMs: Int64 = 0
    ) {
        self.id = id
        self.role = role
        self.content = content
        self.interrupted = interrupted
        self.toolsUsed = toolsUsed
        self.timestampMs = timestampMs
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(UInt64.self, forKey: .id)
        role = try container.decodeIfPresent(String.self, forKey: .role) ?? "assistant"
        content = try container.decodeIfPresent(String.self, forKey: .content) ?? ""
        interrupted = try container.decodeIfPresent(Bool.self, forKey: .interrupted) ?? false
        toolsUsed = try container.decodeIfPresent([String].self, forKey: .toolsUsed) ?? []
        timestampMs = try container.decodeIfPresent(Int64.self, forKey: .timestampMs) ?? 0
    }
}

/// Matches `commands::voice::VoiceUiState`. Field names are the REST JSON keys.
struct VoiceUiState: Codable, Equatable, Sendable {
    var active: Bool
    var startedAtMs: Int64?
    var activeMicrophone: String?
    var inputLevel: Float
    var conversationState: String
    var mode: String
    var turnCount: UInt32
    var providerId: String?
    var model: String?
    var t3ThreadId: String?
    var hermesMode: String
    var hermesConnected: Bool
    var savedHermesMode: String
    var savedHermesUrl: String?
    var savedMode: String
    var savedAecMode: String
    var savedT3ThreadId: String?
    var savedProviderId: String?
    var savedModel: String?
    var savedWorkspacePath: String?
    var ttsState: String
    var ttsSpeaking: Bool
    var piperAvailable: Bool
    var ttsModelPath: String?
    var planTitle: String
    var planGoal: String
    var planMarkdown: String
    var handoffMarkdown: String
    var planPath: String?
    var tasks: [VoiceTaskDto]
    var diagrams: [VoiceDiagramDto]
    var transcript: [VoiceTranscriptItemDto]
    var lastError: String?

    enum CodingKeys: String, CodingKey {
        case active
        case activeMicrophone = "active_microphone"
        case startedAtMs = "started_at_ms"
        case inputLevel = "input_level"
        case conversationState = "conversation_state"
        case mode
        case turnCount = "turn_count"
        case providerId = "provider_id"
        case model
        case t3ThreadId = "t3_thread_id"
        case hermesMode = "hermes_mode"
        case hermesConnected = "hermes_connected"
        case savedHermesMode = "saved_hermes_mode"
        case savedHermesUrl = "saved_hermes_url"
        case savedMode = "saved_mode"
        case savedAecMode = "saved_aec_mode"
        case savedT3ThreadId = "saved_t3_thread_id"
        case savedProviderId = "saved_provider_id"
        case savedModel = "saved_model"
        case savedWorkspacePath = "saved_workspace_path"
        case ttsState = "tts_state"
        case ttsSpeaking = "tts_speaking"
        case piperAvailable = "piper_available"
        case ttsModelPath = "tts_model_path"
        case planTitle = "plan_title"
        case planGoal = "plan_goal"
        case planMarkdown = "plan_markdown"
        case handoffMarkdown = "handoff_markdown"
        case planPath = "plan_path"
        case tasks
        case diagrams
        case transcript
        case lastError = "last_error"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        active = try container.decodeIfPresent(Bool.self, forKey: .active) ?? false
        activeMicrophone = try container.decodeIfPresent(String.self, forKey: .activeMicrophone)
        startedAtMs = try container.decodeIfPresent(Int64.self, forKey: .startedAtMs)
        inputLevel = try container.decodeIfPresent(Float.self, forKey: .inputLevel) ?? 0
        conversationState = try container.decodeIfPresent(String.self, forKey: .conversationState) ?? "off"
        mode = try container.decodeIfPresent(String.self, forKey: .mode) ?? "brainstorm"
        turnCount = try container.decodeIfPresent(UInt32.self, forKey: .turnCount) ?? 0
        providerId = try container.decodeIfPresent(String.self, forKey: .providerId)
        model = try container.decodeIfPresent(String.self, forKey: .model)
        t3ThreadId = try container.decodeIfPresent(String.self, forKey: .t3ThreadId)
        hermesMode = try container.decodeIfPresent(String.self, forKey: .hermesMode) ?? "hybrid"
        hermesConnected = try container.decodeIfPresent(Bool.self, forKey: .hermesConnected) ?? false
        savedHermesMode = try container.decodeIfPresent(String.self, forKey: .savedHermesMode) ?? "hybrid"
        savedHermesUrl = try container.decodeIfPresent(String.self, forKey: .savedHermesUrl)
        savedMode = try container.decodeIfPresent(String.self, forKey: .savedMode) ?? "brainstorm"
        savedAecMode = try container.decodeIfPresent(String.self, forKey: .savedAecMode) ?? "web_rtc_aec3"
        savedT3ThreadId = try container.decodeIfPresent(String.self, forKey: .savedT3ThreadId)
        savedProviderId = try container.decodeIfPresent(String.self, forKey: .savedProviderId)
        savedModel = try container.decodeIfPresent(String.self, forKey: .savedModel)
        savedWorkspacePath = try container.decodeIfPresent(String.self, forKey: .savedWorkspacePath)
        ttsState = try container.decodeIfPresent(String.self, forKey: .ttsState) ?? "idle"
        ttsSpeaking = try container.decodeIfPresent(Bool.self, forKey: .ttsSpeaking) ?? false
        piperAvailable = try container.decodeIfPresent(Bool.self, forKey: .piperAvailable) ?? false
        ttsModelPath = try container.decodeIfPresent(String.self, forKey: .ttsModelPath)
        planTitle = try container.decodeIfPresent(String.self, forKey: .planTitle) ?? ""
        planGoal = try container.decodeIfPresent(String.self, forKey: .planGoal) ?? ""
        planMarkdown = try container.decodeIfPresent(String.self, forKey: .planMarkdown) ?? ""
        handoffMarkdown = try container.decodeIfPresent(String.self, forKey: .handoffMarkdown) ?? ""
        planPath = try container.decodeIfPresent(String.self, forKey: .planPath)
        tasks = try container.decodeIfPresent([VoiceTaskDto].self, forKey: .tasks) ?? []
        diagrams = try container.decodeIfPresent([VoiceDiagramDto].self, forKey: .diagrams) ?? []
        transcript = try container.decodeIfPresent([VoiceTranscriptItemDto].self, forKey: .transcript) ?? []
        lastError = try container.decodeIfPresent(String.self, forKey: .lastError)
    }

    static func idle() -> VoiceUiState {
        VoiceUiState(
            active: false,
            activeMicrophone: nil,
            inputLevel: 0,
            conversationState: "off",
            mode: "brainstorm",
            turnCount: 0,
            providerId: nil,
            model: nil,
            t3ThreadId: nil,
            hermesMode: "hybrid",
            hermesConnected: false,
            savedHermesMode: "hybrid",
            savedHermesUrl: nil,
            savedMode: "brainstorm",
            savedAecMode: "web_rtc_aec3",
            savedT3ThreadId: nil,
            savedProviderId: nil,
            savedModel: nil,
            savedWorkspacePath: nil,
            ttsState: "idle",
            ttsSpeaking: false,
            piperAvailable: false,
            ttsModelPath: nil,
            planTitle: "",
            planGoal: "",
            planMarkdown: "",
            handoffMarkdown: "",
            planPath: nil,
            tasks: [],
            diagrams: [],
            transcript: [],
            lastError: nil
        )
    }

    init(
        active: Bool,
        activeMicrophone: String?,
        inputLevel: Float,
        conversationState: String,
        mode: String,
        turnCount: UInt32,
        providerId: String?,
        model: String?,
        t3ThreadId: String?,
        hermesMode: String,
        hermesConnected: Bool,
        savedHermesMode: String,
        savedHermesUrl: String?,
        savedMode: String,
        savedAecMode: String,
        savedT3ThreadId: String?,
        savedProviderId: String?,
        savedModel: String?,
        savedWorkspacePath: String?,
        ttsState: String,
        ttsSpeaking: Bool,
        piperAvailable: Bool,
        ttsModelPath: String?,
        planTitle: String,
        planGoal: String,
        planMarkdown: String,
        handoffMarkdown: String,
        planPath: String?,
        tasks: [VoiceTaskDto],
        diagrams: [VoiceDiagramDto],
        transcript: [VoiceTranscriptItemDto],
        lastError: String?
    ) {
        self.active = active
        self.activeMicrophone = activeMicrophone
        self.inputLevel = inputLevel
        self.conversationState = conversationState
        self.mode = mode
        self.turnCount = turnCount
        self.providerId = providerId
        self.model = model
        self.t3ThreadId = t3ThreadId
        self.hermesMode = hermesMode
        self.hermesConnected = hermesConnected
        self.savedHermesMode = savedHermesMode
        self.savedHermesUrl = savedHermesUrl
        self.savedMode = savedMode
        self.savedAecMode = savedAecMode
        self.savedT3ThreadId = savedT3ThreadId
        self.savedProviderId = savedProviderId
        self.savedModel = savedModel
        self.savedWorkspacePath = savedWorkspacePath
        self.ttsState = ttsState
        self.ttsSpeaking = ttsSpeaking
        self.piperAvailable = piperAvailable
        self.ttsModelPath = ttsModelPath
        self.planTitle = planTitle
        self.planGoal = planGoal
        self.planMarkdown = planMarkdown
        self.handoffMarkdown = handoffMarkdown
        self.planPath = planPath
        self.tasks = tasks
        self.diagrams = diagrams
        self.transcript = transcript
        self.lastError = lastError
    }

    var displayStatus: String {
        if !active { return "Off" }
        if conversationState == "paused" { return "Paused" }
        if ttsSpeaking || conversationState == "speaking" { return "Speaking" }
        if conversationState == "thinking" { return "Thinking" }
        if conversationState == "listening" { return "Listening" }
        return conversationState.replacingOccurrences(of: "_", with: " ").capitalized
    }

    var pendingApprovals: [VoicePendingApproval] {
        tasks.compactMap { task in
            guard let approval = task.pendingApproval,
                  let approvalId = approval.requestId,
                  !approvalId.isEmpty
            else { return nil }
            let summary = approval.description.isEmpty
                ? (task.summary ?? task.label)
                : approval.description
            let choices = approval.choices.isEmpty ? ["once", "deny"] : approval.choices
            return VoicePendingApproval(
                taskId: task.taskId,
                approvalId: approvalId,
                summary: summary,
                command: approval.command,
                choices: choices,
                label: task.label
            )
        }
    }

    var activeTasks: [VoiceTaskDto] {
        tasks.filter { task in
            task.workState == "working" || task.pendingApproval != nil
        }
    }

    var hasPlanContent: Bool {
        if !planGoal.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return true }
        return planMarkdown.split(separator: "\n").contains {
            let line = $0.trimmingCharacters(in: .whitespaces)
            return !line.isEmpty && !line.hasPrefix("#")
        }
    }

    var planItems: [VoicePlanItem] {
        VoicePlanParser.items(from: planMarkdown)
    }
}

/// Flattened Hermes approval card derived from `tasks[].pending_approval`.
struct VoicePendingApproval: Equatable, Sendable, Identifiable {
    var taskId: String
    var approvalId: String
    var summary: String
    var command: String?
    var choices: [String]
    var label: String

    var id: String { "\(taskId):\(approvalId)" }

    /// Server-allowed Hermes decisions, defaulting to once/deny when omitted.
    var allowedDecisions: [HermesApprovalDecision] {
        let raw = choices.isEmpty ? ["once", "deny"] : choices
        return raw.compactMap { HermesApprovalDecision(rawValue: $0) }
    }
}

struct VoicePlanItem: Equatable, Sendable, Identifiable {
    var id: String
    var section: String
    var text: String
    var done: Bool
}

enum VoicePlanParser {
    /// Extracts checklist rows from living-plan markdown (`## Next Steps` bullets
    /// and GitHub-style `- [ ]` / `- [x]` items).
    static func items(from markdown: String) -> [VoicePlanItem] {
        var items: [VoicePlanItem] = []
        var section = "Plan"
        var index = 0
        for rawLine in markdown.split(separator: "\n", omittingEmptySubsequences: false) {
            let line = rawLine.trimmingCharacters(in: .whitespaces)
            if line.hasPrefix("## ") {
                section = String(line.dropFirst(3)).trimmingCharacters(in: .whitespaces)
                continue
            }
            guard line.hasPrefix("- ") else { continue }
            var text = String(line.dropFirst(2)).trimmingCharacters(in: .whitespaces)
            var done = false
            if text.hasPrefix("[x]") || text.hasPrefix("[X]") {
                done = true
                text = String(text.dropFirst(3)).trimmingCharacters(in: .whitespaces)
            } else if text.hasPrefix("[ ]") {
                text = String(text.dropFirst(3)).trimmingCharacters(in: .whitespaces)
            }
            guard !text.isEmpty else { continue }
            items.append(
                VoicePlanItem(
                    id: "\(section)-\(index)",
                    section: section,
                    text: text,
                    done: done
                )
            )
            index += 1
        }
        return items
    }
}

// MARK: - Hermes / sessions / permissions payloads

/// Matches `hermes_bridge::HermesHealthStatus`.
struct HermesHealthStatus: Codable, Equatable, Sendable {
    var ok: Bool
    var version: String?
    var error: String?
}

/// Matches `archive::VoiceSessionRecordSummary`.
struct VoiceSessionRecordSummary: Codable, Equatable, Sendable, Identifiable {
    var id: String
    var filename: String
    var path: String
    var title: String
    var createdAtMs: Int64
    var turnCount: Int
    var diagramCount: Int
    var mode: String

    enum CodingKeys: String, CodingKey {
        case id
        case filename
        case path
        case title
        case createdAtMs = "created_at_ms"
        case turnCount = "turn_count"
        case diagramCount = "diagram_count"
        case mode
    }
}

enum HermesApprovalDecision: String, Codable, Equatable, Hashable, Sendable, CaseIterable {
    case once
    case session
    case always
    case deny
}

/// Body for `POST /v1/voice/approvals/respond`.
struct HermesApprovalRespondRequest: Codable, Equatable, Sendable {
    var taskId: String
    var approvalId: String
    var decision: HermesApprovalDecision

    enum CodingKeys: String, CodingKey {
        case taskId = "task_id"
        case approvalId = "approval_id"
        case decision
    }

    static func payload(
        taskId: String,
        approvalId: String,
        decision: HermesApprovalDecision
    ) throws -> Data {
        try HandyJSON.encoder.encode(
            HermesApprovalRespondRequest(
                taskId: taskId,
                approvalId: approvalId,
                decision: decision
            )
        )
    }
}

struct VoiceConvoSendRequest: Codable, Equatable, Sendable {
    var text: String
}

struct VoiceStartArgs: Codable, Equatable, Sendable {
    var hermesMode: String?
    var hermesUrl: String?
    var mode: String?
    var t3ThreadId: String?
    var providerId: String?
    var model: String?
    var workspacePath: String?
    var planPath: String?
    var planTitle: String?
    var aecMode: String?

    enum CodingKeys: String, CodingKey {
        case hermesMode = "hermes_mode"
        case hermesUrl = "hermes_url"
        case mode
        case t3ThreadId = "t3_thread_id"
        case providerId = "provider_id"
        case model
        case workspacePath = "workspace_path"
        case planPath = "plan_path"
        case planTitle = "plan_title"
        case aecMode = "aec_mode"
    }
}

struct VoicePlanSendT3Request: Codable, Equatable, Sendable {
    var threadId: String?

    enum CodingKeys: String, CodingKey {
        case threadId = "thread_id"
    }
}

struct VoicePlanSendT3Response: Codable, Equatable, Sendable {
    var ok: Bool
    var result: String?
}

/// Matches `GET /v1/ui/permissions`.
struct PermissionsStatus: Codable, Equatable, Sendable {
    var accessibility: Bool
    var microphone: String
    var onboardingCompleted: Bool

    enum CodingKeys: String, CodingKey {
        case accessibility
        case microphone
        case onboardingCompleted = "onboarding_completed"
    }

    var accessibilityLabel: String {
        accessibility ? "granted" : "required"
    }

    var microphoneAuthorized: Bool {
        microphone == "authorized"
    }

    var isReady: Bool {
        accessibility && microphoneAuthorized
    }

    var microphoneBlocked: Bool {
        microphone == "denied" || microphone == "restricted"
    }

    var needsOnboarding: Bool {
        !onboardingCompleted || !accessibility || microphoneBlocked
    }
}

struct PermissionKindRequest: Codable, Equatable, Sendable {
    var kind: String
}

struct CompleteOnboardingResponse: Codable, Equatable, Sendable {
    var ok: Bool
    var onboardingCompleted: Bool?

    enum CodingKeys: String, CodingKey {
        case ok
        case onboardingCompleted = "onboarding_completed"
    }
}

struct MenubarReadyRequest: Codable, Equatable, Sendable {
    var ready: Bool
}

struct MenubarReadyResponse: Codable, Equatable, Sendable {
    var ok: Bool
    var ready: Bool?
}

/// Voice-related keys from `GET /v1/settings`. Extra keys are ignored.
struct VoiceSettingsPayload: Codable, Equatable, Sendable {
    var voiceTtsVolume: Float?
    var voiceTtsLengthScale: Float?
    var voiceAecMode: String?
    var voiceModeKind: String?
    var voiceHermesMode: String?
    var voiceHermesUrl: String?
    var voiceT3ThreadId: String?
    var voiceFastSilenceMs: UInt64?
    var voiceIncompleteSilenceMs: UInt64?

    enum CodingKeys: String, CodingKey {
        case voiceTtsVolume = "voice_tts_volume"
        case voiceTtsLengthScale = "voice_tts_length_scale"
        case voiceAecMode = "voice_aec_mode"
        case voiceModeKind = "voice_mode_kind"
        case voiceHermesMode = "voice_hermes_mode"
        case voiceHermesUrl = "voice_hermes_url"
        case voiceT3ThreadId = "voice_t3_thread_id"
        case voiceFastSilenceMs = "voice_fast_silence_ms"
        case voiceIncompleteSilenceMs = "voice_incomplete_silence_ms"
    }
}

// MARK: - Native Mermaid flowchart parser

struct MermaidNode: Equatable, Sendable, Identifiable {
    var id: String
    var label: String
}

struct MermaidEdge: Equatable, Sendable {
    var from: String
    var to: String
    var label: String?
}

struct MermaidGraph: Equatable, Sendable {
    var direction: String
    var nodes: [MermaidNode]
    var edges: [MermaidEdge]
}

/// Parses basic `flowchart` / `graph` diagrams (`A --> B`, labeled nodes).
enum MermaidFlowchartParser {
    static func parse(_ source: String) -> MermaidGraph {
        var direction = "TD"
        var nodes: [String: MermaidNode] = [:]
        var nodeOrder: [String] = []
        var edges: [MermaidEdge] = []

        func remember(_ node: MermaidNode) {
            if nodes[node.id] == nil {
                nodeOrder.append(node.id)
                nodes[node.id] = node
            } else if nodes[node.id]?.label == node.id, node.label != node.id {
                nodes[node.id] = node
            }
        }

        for rawLine in source.split(whereSeparator: \.isNewline) {
            var line = String(rawLine).trimmingCharacters(in: .whitespaces)
            if line.isEmpty || line.hasPrefix("%%") { continue }
            if let header = parseHeader(line) {
                direction = header
                continue
            }
            if line.hasSuffix(";") {
                line.removeLast()
                line = line.trimmingCharacters(in: .whitespaces)
            }
            if let edge = parseEdge(line) {
                remember(edge.fromNode)
                remember(edge.toNode)
                edges.append(MermaidEdge(from: edge.fromNode.id, to: edge.toNode.id, label: edge.label))
                continue
            }
            if let node = parseNode(line) {
                remember(node)
            }
        }

        return MermaidGraph(
            direction: direction,
            nodes: nodeOrder.compactMap { nodes[$0] },
            edges: edges
        )
    }

    private static func parseHeader(_ line: String) -> String? {
        let parts = line.split(whereSeparator: \.isWhitespace).map(String.init)
        guard let first = parts.first?.lowercased(),
              first == "flowchart" || first == "graph"
        else { return nil }
        if parts.count >= 2 {
            return parts[1].uppercased()
        }
        return "TD"
    }

    private struct ParsedEdge {
        var fromNode: MermaidNode
        var toNode: MermaidNode
        var label: String?
    }

    private static let edgeOperators = ["-->", "-.->", "==>", "---", "-.-", "==="]

    private static func parseEdge(_ line: String) -> ParsedEdge? {
        for op in edgeOperators {
            guard let range = line.range(of: op) else { continue }
            let left = String(line[..<range.lowerBound]).trimmingCharacters(in: .whitespaces)
            var right = String(line[range.upperBound...]).trimmingCharacters(in: .whitespaces)
            var label: String?
            if right.hasPrefix("|"), let close = right.dropFirst().firstIndex(of: "|") {
                label = String(right[right.index(after: right.startIndex)..<close])
                right = String(right[right.index(after: close)...]).trimmingCharacters(in: .whitespaces)
            }
            guard let fromNode = parseNode(left), let toNode = parseNode(right) else { continue }
            return ParsedEdge(fromNode: fromNode, toNode: toNode, label: label)
        }
        return nil
    }

    static func parseNode(_ raw: String) -> MermaidNode? {
        let text = raw.trimmingCharacters(in: .whitespaces)
        guard !text.isEmpty else { return nil }

        let patterns: [(open: String, close: String)] = [
            ("[[", "]]"),
            ("[(", ")]"),
            ("((", "))"),
            ("[", "]"),
            ("(", ")"),
            ("{", "}"),
        ]
        for pattern in patterns {
            if let open = text.range(of: pattern.open),
               text.hasSuffix(pattern.close),
               open.lowerBound > text.startIndex
            {
                let id = String(text[..<open.lowerBound]).trimmingCharacters(in: .whitespaces)
                let innerStart = open.upperBound
                let innerEnd = text.index(text.endIndex, offsetBy: -pattern.close.count)
                guard innerStart <= innerEnd, isNodeId(id) else { continue }
                var label = String(text[innerStart..<innerEnd]).trimmingCharacters(in: .whitespaces)
                if (label.hasPrefix("\"") && label.hasSuffix("\""))
                    || (label.hasPrefix("'") && label.hasSuffix("'"))
                {
                    label = String(label.dropFirst().dropLast())
                }
                return MermaidNode(id: id, label: label.isEmpty ? id : label)
            }
        }

        guard isNodeId(text) else { return nil }
        return MermaidNode(id: text, label: text)
    }

    private static func isNodeId(_ value: String) -> Bool {
        guard let first = value.first, first.isLetter || first == "_" else { return false }
        return value.unicodeScalars.allSatisfy { scalar in
            CharacterSet.alphanumerics.contains(scalar) || scalar == "_"
        }
    }
}

// MARK: - ControlApiClient Phase N4 endpoints

extension ControlApiClient {
    func getVoiceUiState() async throws -> VoiceUiState {
        try await phaseN4Get("/v1/voice/ui-state")
    }

    /// Posts `/v1/voice/convo/start`. The existing `startConversation()` helper
    /// already hits this path with an empty body; this variant forwards saved
    /// Voice Settings when the canvas starts a session.
    func startVoiceConversation(_ args: VoiceStartArgs = VoiceStartArgs()) async throws -> ConversationStatus {
        try await phaseN4Post("/v1/voice/convo/start", body: args)
    }

    func stopVoiceConversation() async throws -> ConversationStatus {
        try await stopConversation()
    }

    func pauseVoiceConversation() async throws -> ConversationStatus {
        try await pauseConversation()
    }

    func resumeVoiceConversation() async throws -> ConversationStatus {
        try await resumeConversation()
    }

    func sendConversationTurn(_ text: String) async throws -> ConversationStatus {
        try await phaseN4Post("/v1/voice/convo/send", body: VoiceConvoSendRequest(text: text))
    }

    func checkHermesHealth() async throws -> HermesHealthStatus {
        try await phaseN4PostEmpty("/v1/voice/hermes/health")
    }

    func respondToHermesApproval(
        taskId: String,
        approvalId: String,
        decision: HermesApprovalDecision
    ) async throws -> OkResponse {
        try await phaseN4Post(
            "/v1/voice/approvals/respond",
            body: HermesApprovalRespondRequest(
                taskId: taskId,
                approvalId: approvalId,
                decision: decision
            )
        )
    }

    func sendPlanToT3(threadId: String? = nil) async throws -> VoicePlanSendT3Response {
        if let threadId, !threadId.isEmpty {
            return try await phaseN4Post(
                "/v1/voice/plan/send-t3",
                body: VoicePlanSendT3Request(threadId: threadId)
            )
        }
        return try await phaseN4PostEmpty("/v1/voice/plan/send-t3")
    }

    func listVoiceSessions(limit: Int = 20) async throws -> [VoiceSessionRecordSummary] {
        try await phaseN4Get("/v1/voice/sessions?limit=\(limit)")
    }

    func readVoiceSession(id: String) async throws -> String {
        guard let encoded = id.addingPercentEncoding(withAllowedCharacters: .alphanumerics) else {
            throw ControlApiError.invalidResponse
        }
        return try await phaseN4Get("/v1/ui/voice/sessions/\(encoded)")
    }

    func getPermissions() async throws -> PermissionsStatus {
        try await phaseN4Get("/v1/ui/permissions")
    }

    func requestPermission(kind: String) async throws -> PermissionsStatus {
        try await phaseN4Post("/v1/ui/permissions/request", body: PermissionKindRequest(kind: kind))
    }

    func openPermissionSettings(kind: String) async throws -> OkResponse {
        try await phaseN4Post("/v1/ui/permissions/open-settings", body: PermissionKindRequest(kind: kind))
    }

    func initializeInput() async throws -> OkResponse {
        try await phaseN4PostEmpty("/v1/ui/initialize-input")
    }

    func completeOnboarding() async throws -> CompleteOnboardingResponse {
        try await phaseN4PostEmpty("/v1/ui/complete-onboarding")
    }

    func menubarReady(_ ready: Bool = true) async throws -> MenubarReadyResponse {
        try await phaseN4Post("/v1/ui/menubar-ready", body: MenubarReadyRequest(ready: ready))
    }

    func getVoiceSettings() async throws -> VoiceSettingsPayload {
        try await phaseN4Get("/v1/settings")
    }

    // MARK: HTTP (ControlApiClient helpers are file-private)

    private static let phaseN4Session: URLSession = {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 30
        config.timeoutIntervalForResource = 60
        config.waitsForConnectivity = false
        config.httpCookieAcceptPolicy = .never
        config.httpShouldSetCookies = false
        return URLSession(configuration: config)
    }()

    private func phaseN4Get<T: Decodable>(_ path: String) async throws -> T {
        try await phaseN4Send(method: "GET", path: path, body: nil)
    }

    private func phaseN4Post<Body: Encodable, T: Decodable>(_ path: String, body: Body) async throws -> T {
        let data = try HandyJSON.encoder.encode(body)
        return try await phaseN4Send(method: "POST", path: path, body: data)
    }

    private func phaseN4PostEmpty<T: Decodable>(_ path: String) async throws -> T {
        try await phaseN4Send(method: "POST", path: path, body: Data("{}".utf8))
    }

    private func phaseN4Send<T: Decodable>(method: String, path: String, body: Data?) async throws -> T {
        do {
            return try await phaseN4Perform(method: method, path: path, body: body)
        } catch ControlApiError.unauthorized, ControlApiError.forbidden {
            _ = try? loadDiscovery()
            return try await phaseN4Perform(method: method, path: path, body: body)
        }
    }

    private func phaseN4Perform<T: Decodable>(method: String, path: String, body: Data?) async throws -> T {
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
        let (data, response) = try await Self.phaseN4Session.data(for: request)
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
