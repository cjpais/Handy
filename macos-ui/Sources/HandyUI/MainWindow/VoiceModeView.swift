import AppKit
import SwiftUI

enum VoiceModePane: String, CaseIterable, Identifiable, Sendable {
    case canvas
    case settings

    var id: String { rawValue }

    var title: String {
        switch self {
        case .canvas: return "Voice Canvas"
        case .settings: return "Voice Settings"
        }
    }
}

/// Local state for the native Voice Mode canvas. Kept off SwiftUI `@State`
/// macros so Command Line Tools builds keep working.
@MainActor
@Observable
final class VoiceModeModel {
    let appearance: AppAppearance

    private let coordinator: SettingsCoordinator

    init(appearance: AppAppearance, coordinator: SettingsCoordinator) {
        self.appearance = appearance
        self.coordinator = coordinator
    }

    var pane: VoiceModePane = .canvas
    var uiState: VoiceUiState = .idle()
    var sessions: [VoiceSessionRecordSummary] = []
    var settings: VoiceSettingsPayload?
    var hermesHealth: HermesHealthStatus?
    var draft = ""
    var lastError: String?
    var busy = false
    var sendingTurn = false
    var sendingApproval = false
    var sendingPlan = false
    var testingHermes = false
    var showRawMermaid = false
    var selectedDiagramIndex = 0
    var copiedDiagram = false

    var conversationMode = "brainstorm"
    var hermesMode = "hybrid"
    var hermesUrl = ""
    var aecMode = "web_rtc_aec3"
    var ttsVolume: Double = 1
    var ttsSpeed: Double = 1
    var fastSilenceMs: Double = 550
    var incompleteSilenceMs: Double = 2100
    var t3ThreadId = ""

    private var copiedResetTask: Task<Void, Never>?
    private var settingsSequence: UInt64 = 0

    var currentDiagram: VoiceDiagramDto? {
        let diagrams = uiState.diagrams
        guard !diagrams.isEmpty else { return nil }
        let index = min(max(selectedDiagramIndex, 0), diagrams.count - 1)
        return diagrams[index]
    }

    func refresh(client: ControlApiClient) async {
        do {
            uiState = try await client.getVoiceUiState()
            if selectedDiagramIndex >= uiState.diagrams.count {
                selectedDiagramIndex = max(uiState.diagrams.count - 1, 0)
            }
            lastError = uiState.lastError
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func loadSettings(client: ControlApiClient, reloadSessions: Bool = true) async {
        settingsSequence &+= 1
        let sequence = settingsSequence
        do {
            let payload = try await client.getVoiceSettings()
            guard sequence == settingsSequence else { return }
            settings = payload
            conversationMode = payload.voiceModeKind ?? uiState.savedMode
            hermesMode = payload.voiceHermesMode ?? uiState.savedHermesMode
            hermesUrl = payload.voiceHermesUrl ?? uiState.savedHermesUrl ?? ""
            aecMode = payload.voiceAecMode ?? uiState.savedAecMode
            ttsVolume = Double(payload.voiceTtsVolume ?? 1)
            ttsSpeed = Double(payload.voiceTtsLengthScale ?? 1)
            fastSilenceMs = Double(payload.voiceFastSilenceMs ?? 550)
            incompleteSilenceMs = Double(payload.voiceIncompleteSilenceMs ?? 2100)
            t3ThreadId = payload.voiceT3ThreadId ?? uiState.savedT3ThreadId ?? ""
            if reloadSessions {
                let loadedSessions = try await client.listVoiceSessions(limit: 20)
                guard sequence == settingsSequence else { return }
                sessions = loadedSessions
            }
            lastError = nil
        } catch {
            guard sequence == settingsSequence else { return }
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func start(client: ControlApiClient) async {
        busy = true
        defer { busy = false }
        do {
            _ = try await client.startVoiceConversation(
                VoiceStartArgs(
                    hermesMode: hermesMode,
                    hermesUrl: hermesUrl.isEmpty ? nil : hermesUrl,
                    mode: conversationMode,
                    t3ThreadId: t3ThreadId.isEmpty ? nil : t3ThreadId,
                    aecMode: aecMode
                )
            )
            await refresh(client: client)
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func pauseOrResume(client: ControlApiClient) async {
        busy = true
        defer { busy = false }
        do {
            if uiState.conversationState == "paused" {
                _ = try await client.resumeVoiceConversation()
            } else {
                _ = try await client.pauseVoiceConversation()
            }
            await refresh(client: client)
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func stop(client: ControlApiClient) async {
        busy = true
        defer { busy = false }
        do {
            _ = try await client.stopVoiceConversation()
            await refresh(client: client)
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func sendDraft(client: ControlApiClient) async {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty, uiState.active, !sendingTurn else { return }
        sendingTurn = true
        defer { sendingTurn = false }
        do {
            _ = try await client.sendConversationTurn(text)
            draft = ""
            await refresh(client: client)
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func respond(
        to approval: VoicePendingApproval,
        decision: HermesApprovalDecision,
        client: ControlApiClient
    ) async {
        sendingApproval = true
        defer { sendingApproval = false }
        do {
            _ = try await client.respondToHermesApproval(
                taskId: approval.taskId,
                approvalId: approval.approvalId,
                decision: decision
            )
            await refresh(client: client)
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func sendPlan(client: ControlApiClient) async {
        sendingPlan = true
        defer { sendingPlan = false }
        do {
            let thread = t3ThreadId.isEmpty ? uiState.t3ThreadId : t3ThreadId
            _ = try await client.sendPlanToT3(threadId: thread)
            lastError = nil
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func testHermes(client: ControlApiClient) async {
        testingHermes = true
        defer { testingHermes = false }
        do {
            hermesHealth = try await client.checkHermesHealth()
            lastError = hermesHealth?.ok == true ? nil : hermesHealth?.error
        } catch {
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func patchSettings(
        _ patch: SettingsPatch,
        client: ControlApiClient,
        reloadSessions: Bool = true
    ) async {
        settingsSequence &+= 1
        let sequence = settingsSequence
        do {
            try await coordinator.write(optimistic: patch) { _ in try await client.patchSettings(patch) }
            guard sequence == settingsSequence else { return }
            await loadSettings(client: client, reloadSessions: reloadSessions)
        } catch {
            guard sequence == settingsSequence else { return }
            lastError = MainWindowModel.errorMessage(error)
        }
    }

    func copyDiagramSource() {
        guard let mermaid = currentDiagram?.mermaid, !mermaid.isEmpty else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(mermaid, forType: .string)
        copiedDiagram = true
        copiedResetTask?.cancel()
        copiedResetTask = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 1_200_000_000)
            guard !Task.isCancelled else { return }
            self?.copiedDiagram = false
        }
    }
}

/// Native SwiftUI Voice Mode: 2-pane Voice Canvas plus grouped Voice Settings.
struct VoiceModeView: View {
    @Environment(\.strings) private var t
    let client: ControlApiClient
    @Bindable var model: VoiceModeModel

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency

    init(client: ControlApiClient, model: VoiceModeModel) {
        self.client = client
        self.model = model
    }

    var body: some View {
        VStack(spacing: 0) {
            panePicker
            Divider()
            if let error = model.lastError, !error.isEmpty {
                errorBanner(error)
                Divider()
            }
            switch model.pane {
            case .canvas:
                voiceCanvas
            case .settings:
                voiceSettings
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task {
            await model.loadSettings(client: client)
            while !Task.isCancelled {
                await model.refresh(client: client)
                do {
                    try await Task.sleep(nanoseconds: 450_000_000)
                } catch {
                    break
                }
            }
        }
    }

    private var panePicker: some View {
        Picker(t("Voice Mode"), selection: paneBinding) {
            ForEach(VoiceModePane.allCases) { pane in
                Text(t(pane.title)).tag(pane)
            }
        }
        .pickerStyle(.segmented)
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .labelsHidden()
    }

    private var paneBinding: Binding<VoiceModePane> {
        Binding(
            get: { model.pane },
            set: { model.pane = $0 }
        )
    }

    // MARK: - Canvas

    private var voiceCanvas: some View {
        VStack(spacing: 0) {
            conversationHeader.padding(12)
            HSplitView {
                conversationPane.frame(minWidth: 220)
                insightPane.frame(minWidth: 230)
            }
        }
    }

    private var conversationPane: some View {
        VStack(spacing: 12) {
            transcriptList
            composer
        }
        .padding(12)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var conversationHeader: some View {
        HStack(alignment: .center, spacing: 14) {
            VoiceOrbView(
                level: model.uiState.inputLevel,
                status: model.uiState.displayStatus,
                reduceMotion: reduceMotion,
                reduceTransparency: reduceTransparency
            )
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Text(model.appearance.strings(model.uiState.displayStatus))
                        .font(.headline)
                    hermesBadge
                }
                Text(statusHint)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            Spacer(minLength: 4)
            HStack(spacing: 8) {
                if model.uiState.active {
                    Button(model.uiState.conversationState == "paused" ? t("Resume") : t("Pause")) {
                        Task { await model.pauseOrResume(client: client) }
                    }
                    .disabled(model.busy)
                    Button(t("Stop")) {
                        Task { await model.stop(client: client) }
                    }
                    .disabled(model.busy)
                } else {
                    Button(t("Start")) {
                        Task { await model.start(client: client) }
                    }
                    .keyboardShortcut(.defaultAction)
                    .disabled(model.busy)
                }
            }
            .controlSize(.small)
        }
        .padding(12)
        .modifier(RoseGlassCard(tint: RoseGlass.rose, strength: 0.09))
    }

    private var hermesBadge: some View {
        let connected = model.uiState.hermesConnected
        let healthOk = model.hermesHealth?.ok
        let label: String
        if let healthOk {
            label = healthOk ? t("Hermes OK") : t("Hermes Down")
        } else {
            label = connected ? t("Hermes Connected") : t("Hermes Idle")
        }
        return Text(label)
            .font(.caption.weight(.medium))
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(
                Capsule().fill((healthOk ?? connected) ? RoseGlass.moss.opacity(0.18) : Color.secondary.opacity(0.14))
            )
    }

    private var statusHint: String {
        if let mic = model.uiState.activeMicrophone, !mic.isEmpty, model.uiState.active {
            return t.mode(model.conversationMode) + " · " + mic
        }
        return t.mode(model.conversationMode) + " · " + t("Default Microphone")
    }

    private var transcriptList: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 10) {
                if model.uiState.transcript.isEmpty {
                    Text(t("The conversation transcript appears here."))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, minHeight: 120)
                } else {
                    ForEach(model.uiState.transcript) { item in
                        transcriptBubble(item)
                    }
                }
            }
            .padding(.vertical, 4)
        }
        .defaultScrollAnchor(.bottom)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func transcriptBubble(_ item: VoiceTranscriptItemDto) -> some View {
        HStack {
            if item.isUser { Spacer(minLength: 40) }
            VStack(alignment: item.isUser ? .trailing : .leading, spacing: 4) {
                Text(item.isUser ? t("You") : "Handy")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                Text(item.content)
                    .font(.callout)
                    .textSelection(.enabled)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background(
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .fill(item.isUser ? RoseGlass.deepRose.opacity(0.18) : Color.primary.opacity(0.06))
                    )
                if item.interrupted {
                    Text(t("Interrupted"))
                        .font(.caption2)
                        .foregroundStyle(RoseGlass.amber)
                }
            }
            if !item.isUser { Spacer(minLength: 40) }
        }
    }

    private var composer: some View {
        HStack(spacing: 8) {
            TextField(t("Type a message"), text: draftBinding)
                .textFieldStyle(.roundedBorder)
                .onSubmit {
                    Task { await model.sendDraft(client: client) }
                }
                .disabled(!model.uiState.active || model.sendingTurn)
            Button(t("Send")) {
                Task { await model.sendDraft(client: client) }
            }
            .keyboardShortcut(.return, modifiers: [])
            .disabled(
                !model.uiState.active
                    || model.sendingTurn
                    || model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            )
        }
    }

    private var draftBinding: Binding<String> {
        Binding(
            get: { model.draft },
            set: { model.draft = $0 }
        )
    }

    // MARK: - Right pane

    private var insightPane: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                if !model.uiState.pendingApprovals.isEmpty { approvalsSection }
                if !model.uiState.activeTasks.isEmpty { activeTasksSection }
                planSection
                diagramSection
            }
            .padding(12)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var approvalsSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(t("Hermes Pending Approvals"))
                .font(.headline)
            ForEach(model.uiState.pendingApprovals) { approval in
                approvalCard(approval)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(RoseGlassCard(tint: RoseGlass.amber, strength: 0.14))
    }

    private func approvalCard(_ approval: VoicePendingApproval) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(approval.label)
                .font(.subheadline.weight(.semibold))
            Text(approval.summary)
                .font(.callout)
                .textSelection(.enabled)
            if let command = approval.command, command != approval.summary, !command.isEmpty {
                Text(command)
                    .font(.caption.monospaced())
                    .textSelection(.enabled)
                    .foregroundStyle(.secondary)
            }
            HStack(spacing: 8) {
                ForEach(approval.allowedDecisions, id: \.self) { decision in
                    Button(approvalButtonTitle(decision)) {
                        Task { await model.respond(to: approval, decision: decision, client: client) }
                    }
                }
            }
            .controlSize(.small)
            .disabled(model.sendingApproval)
        }
        .padding(10)
        .background(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(Color.primary.opacity(0.05))
        )
    }

    private var activeTasksSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(t("Active Tasks"))
                .font(.headline)
            ForEach(model.uiState.activeTasks) { task in
                VStack(alignment: .leading, spacing: 2) {
                    Text(task.label)
                        .font(.subheadline.weight(.medium))
                    Text(task.progress ?? t.mode(task.workState))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .menuBarGlass(reduceTransparency: reduceTransparency)
    }

    private var planSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(model.uiState.planTitle.isEmpty ? t("Live Plan") : model.uiState.planTitle)
                    .font(.headline)
                Spacer()
                Button(t("Send Plan to T3")) {
                    Task { await model.sendPlan(client: client) }
                }
                .controlSize(.small)
                .disabled(model.sendingPlan)
            }
            if !model.uiState.planGoal.isEmpty {
                Text(model.uiState.planGoal)
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            if model.uiState.planItems.isEmpty {
                Text(model.uiState.planMarkdown.isEmpty ? t("The living plan is empty.") : model.uiState.planMarkdown)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            } else {
                ForEach(model.uiState.planItems) { item in
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: item.done ? "checkmark.circle.fill" : "circle")
                            .foregroundStyle(item.done ? RoseGlass.moss : Color.secondary)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(item.text)
                                .font(.callout)
                            Text(item.section)
                                .font(.caption2)
                                .foregroundStyle(.tertiary)
                        }
                    }
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .menuBarGlass(reduceTransparency: reduceTransparency)
    }

    private var diagramSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(model.currentDiagram?.title ?? t("Diagram"))
                    .font(.headline)
                Spacer()
                if model.uiState.diagrams.count > 1 {
                    Picker(t("Diagram"), selection: diagramIndexBinding) {
                        ForEach(Array(model.uiState.diagrams.enumerated()), id: \.element.id) { index, diagram in
                            Text(diagram.title.isEmpty ? t("Diagram") + " \(index + 1)" : diagram.title)
                                .tag(index)
                        }
                    }
                    .labelsHidden()
                    .frame(maxWidth: 160)
                }
                Toggle(t("Source"), isOn: rawMermaidBinding)
                    .toggleStyle(.switch)
                    .controlSize(.small)
                Button(model.copiedDiagram ? t("Copied") : t("Copy")) {
                    model.copyDiagramSource()
                }
                .controlSize(.small)
                .disabled(model.currentDiagram == nil)
            }
            if let diagram = model.currentDiagram {
                if model.showRawMermaid {
                    ScrollView {
                        Text(diagram.mermaid)
                            .font(.caption.monospaced())
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .frame(minHeight: 180)
                } else {
                    MermaidCanvasView(source: diagram.mermaid)
                        .frame(minHeight: 180)
                }
            } else {
                Text(t("Diagrams drawn during the conversation appear here."))
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, minHeight: 120)
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .menuBarGlass(reduceTransparency: reduceTransparency)
    }

    private var diagramIndexBinding: Binding<Int> {
        Binding(
            get: { model.selectedDiagramIndex },
            set: { model.selectedDiagramIndex = $0 }
        )
    }

    private var rawMermaidBinding: Binding<Bool> {
        Binding(
            get: { model.showRawMermaid },
            set: { model.showRawMermaid = $0 }
        )
    }

    // MARK: - Settings

    private var voiceSettings: some View {
        Form {
            Section(t("Conversation")) {
                Picker(t("Mode"), selection: conversationModeBinding) {
                    Text(t("Brainstorm")).tag("brainstorm")
                    Text(t("Pair Programming")).tag("pair_programming")
                    Text(t("Background Companion")).tag("background_companion")
                }
                .disabled(model.uiState.active)
                Picker(t("AEC"), selection: aecModeBinding) {
                    Text("WebRTC AEC3").tag("web_rtc_aec3")
                    Text(t("Bypass")).tag("bypass")
                }
                .disabled(model.uiState.active)
                TextField(t("T3 Thread ID"), text: t3ThreadBinding)
                    .disabled(model.uiState.active)
                    .onSubmit {
                        Task { await persistT3Thread() }
                    }
            }

            Section("Hermes") {
                Picker(t("Hermes Mode"), selection: hermesModeBinding) {
                    Text(t("Hybrid")).tag("hybrid")
                    Text(t("Direct")).tag("direct")
                    Text(t("Off")).tag("off")
                }
                .disabled(model.uiState.active)
                TextField(t("Gateway URL"), text: hermesUrlBinding)
                    .disabled(model.uiState.active)
                    .onSubmit {
                        Task { await persistHermesUrl() }
                    }
                HStack {
                    Button(model.testingHermes ? t("Testing…") : t("Test Hermes")) {
                        Task { await model.testHermes(client: client) }
                    }
                    .disabled(model.testingHermes)
                    if let health = model.hermesHealth {
                        Text(health.ok ? (health.version.map { "OK · \($0)" } ?? "OK") : (health.error ?? t("Unreachable")))
                            .font(.caption)
                            .foregroundStyle(health.ok ? Color.secondary : RoseGlass.amber)
                    }
                }
            }

            Section(t("Piper TTS")) {
                LabeledContent(t("Volume")) {
                    Slider(value: ttsVolumeBinding, in: 0...1) { editing in
                        if !editing {
                            Task { await commitTtsVolume() }
                        }
                    }
                }
                LabeledContent(t("Speed")) {
                    Slider(value: ttsSpeedBinding, in: 0.5...2) { editing in
                        if !editing {
                            Task { await commitTtsSpeed() }
                        }
                    }
                }
                Text(model.uiState.piperAvailable ? t("Piper is available.") : t("Piper is not available."))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Section(t("Silence Thresholds")) {
                LabeledContent(t("Fast silence (ms)")) {
                    Slider(value: fastSilenceBinding, in: 350...1500, step: 50) { editing in
                        if !editing {
                            Task { await commitFastSilence() }
                        }
                    }
                }
                Text("\(Int(model.fastSilenceMs)) " + t("ms"))
                    .font(.caption)
                    .foregroundStyle(.secondary)
                LabeledContent(t("Incomplete silence (ms)")) {
                    Slider(value: incompleteSilenceBinding, in: 1200...4000, step: 50) { editing in
                        if !editing {
                            Task { await commitIncompleteSilence() }
                        }
                    }
                }
                Text("\(Int(model.incompleteSilenceMs)) " + t("ms"))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Section(t("Archived Sessions")) {
                if model.sessions.isEmpty {
                    Text(t("No archived sessions yet."))
                        .foregroundStyle(.secondary)
                } else {
                    ForEach(model.sessions) { session in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(session.title)
                            Text(t.mode(session.mode) + " · " + t("Turns") + ": \(session.turnCount) · " + t("Diagrams") + ": \(session.diagramCount)")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
            }
        }
        .formStyle(.grouped)
        .task {
            await model.loadSettings(client: client)
        }
    }

    private var conversationModeBinding: Binding<String> {
        Binding(
            get: { model.conversationMode },
            set: { value in
                model.conversationMode = value
                Task {
                    await model.patchSettings(SettingsPatch(["voice_mode_kind": .string(value)]), client: client)
                }
            }
        )
    }

    private var aecModeBinding: Binding<String> {
        Binding(
            get: { model.aecMode },
            set: { value in
                model.aecMode = value
                Task {
                    await model.patchSettings(SettingsPatch(["voice_aec_mode": .string(value)]), client: client)
                }
            }
        )
    }

    private var hermesModeBinding: Binding<String> {
        Binding(
            get: { model.hermesMode },
            set: { value in
                model.hermesMode = value
                Task {
                    await model.patchSettings(SettingsPatch(["voice_hermes_mode": .string(value)]), client: client)
                }
            }
        )
    }

    private var hermesUrlBinding: Binding<String> {
        Binding(
            get: { model.hermesUrl },
            set: { model.hermesUrl = $0 }
        )
    }

    private var t3ThreadBinding: Binding<String> {
        Binding(
            get: { model.t3ThreadId },
            set: { model.t3ThreadId = $0 }
        )
    }

    private var ttsVolumeBinding: Binding<Double> {
        Binding(
            get: { model.ttsVolume },
            set: { model.ttsVolume = $0 }
        )
    }

    private var ttsSpeedBinding: Binding<Double> {
        Binding(
            get: { model.ttsSpeed },
            set: { model.ttsSpeed = $0 }
        )
    }

    private var fastSilenceBinding: Binding<Double> {
        Binding(
            get: { model.fastSilenceMs },
            set: { model.fastSilenceMs = $0 }
        )
    }

    private var incompleteSilenceBinding: Binding<Double> {
        Binding(
            get: { model.incompleteSilenceMs },
            set: { model.incompleteSilenceMs = $0 }
        )
    }

    private func commitTtsVolume() async {
        await model.patchSettings(
            SettingsPatch(["voice_tts_volume": .double(model.ttsVolume)]),
            client: client,
            reloadSessions: false
        )
    }

    private func commitTtsSpeed() async {
        await model.patchSettings(
            SettingsPatch(["voice_tts_length_scale": .double(model.ttsSpeed)]),
            client: client,
            reloadSessions: false
        )
    }

    private func commitFastSilence() async {
        await model.patchSettings(
            SettingsPatch(["voice_fast_silence_ms": .int(Int(model.fastSilenceMs))]),
            client: client,
            reloadSessions: false
        )
    }

    private func commitIncompleteSilence() async {
        await model.patchSettings(
            SettingsPatch(["voice_incomplete_silence_ms": .int(Int(model.incompleteSilenceMs))]),
            client: client,
            reloadSessions: false
        )
    }

    private func approvalButtonTitle(_ decision: HermesApprovalDecision) -> String {
        switch decision {
        case .once: return t("Allow Once")
        case .session: return t("Allow Session")
        case .always: return t("Allow Always")
        case .deny: return t("Deny")
        }
    }

    private func persistHermesUrl() async {
        let trimmed = model.hermesUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        let value: SettingsPatchValue = trimmed.isEmpty ? .null : .string(trimmed)
        await model.patchSettings(SettingsPatch(["voice_hermes_url": value]), client: client)
    }

    private func persistT3Thread() async {
        let trimmed = model.t3ThreadId.trimmingCharacters(in: .whitespacesAndNewlines)
        let value: SettingsPatchValue = trimmed.isEmpty ? .null : .string(trimmed)
        await model.patchSettings(SettingsPatch(["voice_t3_thread_id": value]), client: client)
    }

    private func errorBanner(_ error: String) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .foregroundStyle(RoseGlass.amber)
            Text(t(error))
                .font(.callout)
                .lineLimit(2)
            Spacer(minLength: 8)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
    }
}

/// Audio-reactive Liquid Glass orb. Animation is gated on Reduce Motion and silence.
private struct VoiceOrbView: View {
    @Environment(\.strings) private var t
    var level: Float
    var status: String
    var reduceMotion: Bool
    var reduceTransparency: Bool

    var body: some View {
        TimelineView(.animation(minimumInterval: reduceMotion || isSilent ? 1 : 1.0 / 30.0, paused: reduceMotion || isSilent)) { timeline in
            let pulse = pulseAmount(at: timeline.date)
            Canvas { context, size in
                let side = min(size.width, size.height)
                let center = CGPoint(x: size.width / 2, y: size.height / 2)
                let radius = side * 0.28 * (1 + pulse)
                let halo = Path(ellipseIn: CGRect(
                    x: center.x - radius * 1.45,
                    y: center.y - radius * 1.45,
                    width: radius * 2.9,
                    height: radius * 2.9
                ))
                context.fill(halo, with: .color(orbColor.opacity(0.18 + Double(pulse))))
                let core = Path(ellipseIn: CGRect(
                    x: center.x - radius,
                    y: center.y - radius,
                    width: radius * 2,
                    height: radius * 2
                ))
                context.fill(core, with: .radialGradient(
                    Gradient(colors: [.white, orbColor, RoseGlass.deepRose]),
                    center: CGPoint(x: center.x - radius * 0.3, y: center.y - radius * 0.5),
                    startRadius: 0, endRadius: radius * 1.6
                ))
            }
        }
        .frame(width: 72, height: 72)
        .hudGlass(in: Circle(), interactive: false, reduceTransparency: reduceTransparency)
        .accessibilityLabel(t(status))
    }

    private var isSilent: Bool {
        status != "Listening" || level < 0.02
    }

    private var orbColor: Color {
        switch status {
        case "Listening": return RoseGlass.rose
        case "Thinking": return RoseGlass.amber
        case "Speaking": return RoseGlass.cyan
        case "Paused": return .secondary
        default: return .secondary
        }
    }

    private func pulseAmount(at date: Date) -> CGFloat {
        guard !reduceMotion else { return 0 }
        guard !isSilent else {
            return CGFloat(min(max(level, 0), 1)) * 0.08
        }
        let wave = (sin(date.timeIntervalSinceReferenceDate * 6) + 1) / 2
        let live = CGFloat(min(max(level, 0), 1))
        return 0.04 + live * 0.18 + CGFloat(wave) * 0.04 * live
    }
}

/// Native Canvas layout for basic Mermaid `flowchart` / `graph` diagrams.
struct MermaidCanvasView: View {
    var source: String

    var body: some View {
        let graph = MermaidFlowchartParser.parse(source)
        Canvas { context, size in
            guard !graph.nodes.isEmpty else { return }
            let layout = MermaidLayout.layout(graph: graph, in: size)
            for edge in graph.edges {
                guard let from = layout[edge.from], let to = layout[edge.to] else { continue }
                var path = Path()
                path.move(to: from.center)
                path.addLine(to: to.center)
                context.stroke(path, with: .color(.secondary), lineWidth: 1.5)
                if let label = edge.label, !label.isEmpty {
                    let mid = CGPoint(x: (from.center.x + to.center.x) / 2, y: (from.center.y + to.center.y) / 2)
                    context.draw(
                        Text(label).font(.caption2).foregroundStyle(.secondary),
                        at: mid
                    )
                }
            }
            for node in graph.nodes {
                guard let rect = layout[node.id]?.rect else { continue }
                let shape = Path(roundedRect: rect, cornerRadius: 8)
                context.fill(shape, with: .color(RoseGlass.deepRose.opacity(0.16)))
                context.stroke(shape, with: .color(RoseGlass.deepRose.opacity(0.55)), lineWidth: 1)
                context.draw(
                    Text(node.label).font(.caption).foregroundStyle(.primary),
                    in: rect.insetBy(dx: 6, dy: 6)
                )
            }
        }
        .background(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(Color.primary.opacity(0.04))
        )
    }
}

private enum MermaidLayout {
    struct NodeFrame {
        var rect: CGRect
        var center: CGPoint { CGPoint(x: rect.midX, y: rect.midY) }
    }

    static func layout(graph: MermaidGraph, in size: CGSize) -> [String: NodeFrame] {
        let horizontal = ["LR", "RL"].contains(graph.direction.uppercased())
        let ranks = ranks(for: graph)
        let rankCount = max((ranks.values.max() ?? 0) + 1, 1)
        var buckets: [Int: [MermaidNode]] = [:]
        for node in graph.nodes {
            buckets[ranks[node.id] ?? 0, default: []].append(node)
        }

        let nodeWidth: CGFloat = 108
        let nodeHeight: CGFloat = 36
        var frames: [String: NodeFrame] = [:]
        for rank in 0..<rankCount {
            let nodes = buckets[rank] ?? []
            let count = max(nodes.count, 1)
            for (index, node) in nodes.enumerated() {
                let rect: CGRect
                if horizontal {
                    let x = 16 + CGFloat(rank) * ((size.width - 32) / CGFloat(rankCount))
                    let y = 16 + CGFloat(index) * ((size.height - 32) / CGFloat(count))
                    rect = CGRect(x: x, y: y, width: nodeWidth, height: nodeHeight)
                } else {
                    let x = 16 + CGFloat(index) * ((size.width - 32) / CGFloat(count))
                    let y = 16 + CGFloat(rank) * ((size.height - 32) / CGFloat(rankCount))
                    rect = CGRect(x: x, y: y, width: nodeWidth, height: nodeHeight)
                }
                frames[node.id] = NodeFrame(rect: rect)
            }
        }
        return frames
    }

    private static func ranks(for graph: MermaidGraph) -> [String: Int] {
        var ranks: [String: Int] = [:]
        for node in graph.nodes {
            ranks[node.id] = 0
        }
        var changed = true
        var guardCount = 0
        while changed && guardCount < graph.nodes.count + 2 {
            changed = false
            guardCount += 1
            for edge in graph.edges {
                let next = (ranks[edge.from] ?? 0) + 1
                if next > (ranks[edge.to] ?? 0) {
                    ranks[edge.to] = next
                    changed = true
                }
            }
        }
        if graph.direction.uppercased() == "BT" || graph.direction.uppercased() == "RL" {
            let maxRank = ranks.values.max() ?? 0
            for key in ranks.keys {
                ranks[key] = maxRank - (ranks[key] ?? 0)
            }
        }
        return ranks
    }
}
