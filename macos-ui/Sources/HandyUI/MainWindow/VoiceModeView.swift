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

struct VoiceStudioToolbar: View {
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @Bindable var model: VoiceModeModel

    var body: some View {
        HStack(spacing: 8) {
            hermesBadge
            Spacer(minLength: 4)
            RosePillChip(text: t.mode(model.hermesMode), color: .secondary)
                .fixedSize()
            RoseSegmentedPill(title: t("Voice Mode"), selection: $model.pane,
                              options: VoiceModePane.allCases) { t($0 == .canvas ? "Canvas" : "Voice Settings Tab") }
        }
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
        let pending = !model.uiState.pendingApprovals.isEmpty
        return HStack(spacing: 4) {
            RosePillChip(text: label, color: (healthOk ?? connected) ? RoseGlass.moss : .secondary)
            if pending {
                Image(systemName: "exclamationmark.circle.fill")
                    .font(.caption)
                    .foregroundStyle(RoseGlass.amber)
                    .symbolEffect(.pulse, isActive: motion.enabled)
                    .accessibilityLabel(t("Hermes approval pending"))
            }
        }
    }

}

/// Native SwiftUI Voice Mode: 2-pane Voice Canvas plus grouped Voice Settings.
struct VoiceModeView: View {
    @Environment(\.strings) private var t
    let client: ControlApiClient
    @Bindable var model: VoiceModeModel
    var snapshot: Bool

    @Environment(\.roseMotion) private var motion
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceTransparency) private var opaque
    private var palette: RosePalette { RosePalette(colorScheme: scheme, reduceTransparency: opaque) }

    init(client: ControlApiClient, model: VoiceModeModel, snapshot: Bool = false) {
        self.client = client
        self.model = model
        self.snapshot = snapshot
    }

    var body: some View {
        VStack(spacing: 0) {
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
            guard !snapshot else { return }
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

    private var voiceCanvas: some View {
        HStack(spacing: 0) {
            conversationPane
                .frame(minWidth: 320, maxWidth: .infinity)
            Rectangle().fill(.primary.opacity(0.08)).frame(width: 1)
            insightPane
                .frame(minWidth: 260, idealWidth: 292, maxWidth: 310)
        }
        .buttonStyle(RosePillButtonStyle())
    }

    private var conversationPane: some View {
        VStack(spacing: 12) {
            conversationHeader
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
                status: model.uiState.displayStatus
            )
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Text(model.appearance.strings(model.uiState.displayStatus))
                        .font(.headline)
                        .lineLimit(1)
                }
                Text(statusHint)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            .layoutPriority(1)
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
                    .buttonStyle(RosePillButtonStyle(tone: .rose, glass: true))
                    .disabled(model.busy)
                } else {
                    Button(t("Start")) {
                        Task { await model.start(client: client) }
                    }
                    .buttonStyle(RosePillButtonStyle(tone: .rose, glass: true))
                    .keyboardShortcut(.defaultAction)
                    .disabled(model.busy)
                }
            }
            .controlSize(.small)
            .fixedSize(horizontal: true, vertical: false)
        }
        .padding(12)
        .modifier(RoseGlassCard(tint: RoseGlass.rose, strength: 0.09))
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
                            .transition(motion.enabled ? .opacity.combined(with: .offset(y: 4)) : .identity)
                    }
                }
            }
            .padding(.vertical, 4)
            .animation(motion.reveal, value: model.uiState.transcript.map(\.id))
        }
        .defaultScrollAnchor(.bottom, for: .initialOffset)
        .defaultScrollAnchor(.bottom, for: .sizeChanges)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func transcriptBubble(_ item: VoiceTranscriptItemDto) -> some View {
        let shape = UnevenRoundedRectangle(topLeadingRadius: 11, bottomLeadingRadius: item.isUser ? 11 : 3,
                                           bottomTrailingRadius: item.isUser ? 3 : 11, topTrailingRadius: 11)
        let rose = RosePalette.color(palette.dark ? 0xF28CBB : 0xDA5893)
        let fill = item.isUser ? rose.opacity(palette.dark ? 0.18 : 0.13) : palette.cardFill
        let border = item.isUser ? RosePalette.color(0xF28CBB).opacity(0.26) : palette.cardBorder
        return HStack {
            if item.isUser { Spacer(minLength: 40) }
            VStack(alignment: item.isUser ? .trailing : .leading, spacing: 4) {
                Text(item.content)
                    .font(.callout)
                    .textSelection(.enabled)
                    .padding(.horizontal, 10)
                    .padding(.vertical, 8)
                    .background {
                        if opaque && item.isUser { shape.fill(palette.cardFill) }
                        shape.fill(fill)
                        shape.strokeBorder(border)
                    }
                    .accessibilityLabel(item.isUser ? t("You") + ", " + item.content : "Handy, " + item.content)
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
                .textFieldStyle(.plain)
                .onSubmit {
                    Task { await model.sendDraft(client: client) }
                }
                .disabled(!model.uiState.active || model.sendingTurn)
            Button(t("Send")) {
                Task { await model.sendDraft(client: client) }
            }
            .buttonStyle(RosePillButtonStyle(tone: .rose))
            .keyboardShortcut(.return, modifiers: [])
            .disabled(
                !model.uiState.active
                    || model.sendingTurn
                    || model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            )
        }
        .padding(7)
        .modifier(RoseGlassCard())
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
                ForEach(model.uiState.pendingApprovals) { approval in
                    approvalCard(approval)
                        .transition(motion.cardTransition)
                }
                if !model.uiState.activeTasks.isEmpty {
                    activeTasksSection.transition(motion.cardTransition)
                }
                planSection
                diagramSection
            }
            .padding(12)
            .animation(motion.reveal, value: model.uiState.pendingApprovals.map(\.id))
            .animation(motion.reveal, value: model.uiState.activeTasks.map(\.id))
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private func approvalCard(_ approval: VoicePendingApproval) -> some View {
        let gold = RosePalette.color(0xFBBF24)
        let shape = RoundedRectangle(cornerRadius: 11)
        return VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Label(approval.label, systemImage: "bolt.fill")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(palette.dark ? gold : RoseGlass.amber)
                    .accessibilityAddTraits(.isHeader)
                Spacer(minLength: 4)
                if let command = approval.command, command != approval.summary, !command.isEmpty {
                    Text(command)
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.trailing)
                        .textSelection(.enabled)
                }
            }
            Text(approval.summary)
                .font(.callout)
                .textSelection(.enabled)
            WrappingRow(spacing: 6, lineSpacing: 6) {
                ForEach(approval.allowedDecisions, id: \.self) { decision in
                    Button(approvalButtonTitle(decision)) {
                        Task { await model.respond(to: approval, decision: decision, client: client) }
                    }
                    .buttonStyle(RosePillButtonStyle(tone: decision == .deny ? .destructive :
                                                    decision != .session ? .moss : .neutral))
                }
            }
            .controlSize(.small)
            .disabled(model.sendingApproval)
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background {
            if opaque { shape.fill(palette.cardFill) }
            shape.fill(gold.opacity(palette.dark ? 0.10 : 0.12))
            shape.strokeBorder(gold.opacity(0.32))
        }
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
        .modifier(RoseGlassCard())
    }

    private var planSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(model.uiState.planTitle.isEmpty ? t("Live Plan") : model.uiState.planTitle)
                    .font(.headline)
                Spacer()
                Button(t("Send to T3") + " →") {
                    Task { await model.sendPlan(client: client) }
                }
                .accessibilityLabel(t("Send Plan to T3"))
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
                            .contentTransition(motion.enabled ? .symbolEffect(.replace) : .identity)
                            .symbolEffect(.bounce, value: motion.enabled && item.done)
                            .animation(motion.snappy, value: item.done)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(item.text)
                                .font(.callout)
                            if item.section != "Plan" {
                                Text(item.section).font(.caption2).foregroundStyle(.tertiary)
                            }
                        }
                    }
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(RoseGlassCard())
    }

    private var diagramSection: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(model.currentDiagram?.title ?? t("Diagram"))
                    .font(.headline)
                Spacer()
            }
            HStack(spacing: 8) {
                if model.uiState.diagrams.count > 1 {
                    Picker(t("Diagram"), selection: diagramIndexBinding) {
                        ForEach(Array(model.uiState.diagrams.enumerated()), id: \.element.id) { index, diagram in
                            Text(diagram.title.isEmpty ? t("Diagram") + " \(index + 1)" : diagram.title)
                                .tag(index)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.menu)
                    .fixedSize(horizontal: true, vertical: false)
                    .frame(maxWidth: 170, alignment: .trailing)
                }
                Button {
                    rawMermaidBinding.wrappedValue.toggle()
                } label: {
                    Label(t("Source"), systemImage: "chevron.left.forwardslash.chevron.right")
                }
                .buttonStyle(RosePillButtonStyle(tone: model.showRawMermaid ? .rose : .neutral))
                .accessibilityAddTraits(model.showRawMermaid ? .isSelected : [])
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
                    .frame(minHeight: 100)
                } else {
                    MermaidCanvasView(source: diagram.mermaid)
                        .frame(minHeight: 100)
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
        .modifier(RoseGlassCard())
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
        RoseSettingsPage {
            RoseSectionCard(t("Conversation")) {
                RoseMenuPickerRow(t("Mode"), selection: conversationModeBinding) {
                    Text(t("Brainstorm")).tag("brainstorm")
                    Text(t("Pair Programming")).tag("pair_programming")
                    Text(t("Background Companion")).tag("background_companion")
                }
                .disabled(model.uiState.active)
                RoseMenuPickerRow(t("AEC"), selection: aecModeBinding) {
                    Text("WebRTC AEC3").tag("web_rtc_aec3")
                    Text(t("Bypass")).tag("bypass")
                }
                .disabled(model.uiState.active)
                RoseSettingRow(title: t("T3 Thread ID")) {
                    TextField(t("T3 Thread ID"), text: t3ThreadBinding, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                        .disabled(model.uiState.active)
                        .onSubmit {
                            Task { await persistT3Thread() }
                        }
                }
            }

            RoseSectionCard("Hermes") {
                RoseMenuPickerRow(t("Hermes Mode"), selection: hermesModeBinding) {
                    Text(t("Hybrid")).tag("hybrid")
                    Text(t("Direct")).tag("direct")
                    Text(t("Off")).tag("off")
                }
                .disabled(model.uiState.active)
                RoseSettingRow(title: t("Gateway URL")) {
                    TextField(t("Gateway URL"), text: hermesUrlBinding, prompt: Text(""))
                        .modifier(RoseTextFieldStyle())
                        .frame(maxWidth: 220)
                        .disabled(model.uiState.active)
                        .onSubmit {
                            Task { await persistHermesUrl() }
                        }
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

            RoseSectionCard(t("Piper TTS")) {
                sliderRow(t("Volume"), readout: model.ttsVolume.formatted(.percent.locale(t.locale))) {
                    Slider(value: ttsVolumeBinding, in: 0...1) { editing in
                        if !editing {
                            Task { await commitTtsVolume() }
                        }
                    }
                }
                sliderRow(t("Speed"), readout: model.ttsSpeed.formatted(.number.precision(.fractionLength(2)).locale(t.locale)) + "×") {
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

            RoseSectionCard(t("Silence Thresholds")) {
                sliderRow(t("Fast silence (ms)"), readout: Int(model.fastSilenceMs).formatted(.number.locale(t.locale))) {
                    Slider(value: fastSilenceBinding, in: 350...1500, step: 50) { editing in
                        if !editing {
                            Task { await commitFastSilence() }
                        }
                    }
                }
                sliderRow(t("Incomplete silence (ms)"), readout: Int(model.incompleteSilenceMs).formatted(.number.locale(t.locale))) {
                    Slider(value: incompleteSilenceBinding, in: 1200...4000, step: 50) { editing in
                        if !editing {
                            Task { await commitIncompleteSilence() }
                        }
                    }
                }
            }

            RoseSectionCard(t("Archived Sessions")) {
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

    private func sliderRow<Control: View>(
        _ title: String, readout: String, @ViewBuilder slider: () -> Control
    ) -> some View {
        let control = slider()
        return RoseSettingRow(title: title) {
            HStack(spacing: 8) {
                control
                    .controlSize(.small)
                    .frame(maxWidth: 200)
                    .accessibilityLabel(title)
                Text(readout)
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)
                    .frame(width: 46)
                    .padding(.vertical, 3)
                    .background(Color.primary.opacity(0.07), in: Capsule())
                    .accessibilityHidden(true)
            }
        }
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
    let level: Float
    let status: String
    @Environment(\.strings) private var t
    @Environment(\.roseMotion) private var motion
    @Environment(\.accessibilityReduceTransparency) private var opaque

    var body: some View {
        TimelineView(.animation(minimumInterval: 1.0 / 30, paused: !motion.enabled || isSilent)) { timeline in
            let phase = motion.enabled && !isSilent ? timeline.date.timeIntervalSinceReferenceDate * 2 : 0
            orb(phase: phase)
        }
        .frame(width: 46, height: 46)
        .accessibilityLabel(t(status))
    }

    private var isSilent: Bool {
        switch status {
        case "Speaking", "Thinking": false
        case "Listening": level < 0.02
        default: true
        }
    }

    private var colors: [Color] {
        let values: [UInt32] = switch status {
        case "Listening": [0xFFE3F1, 0xF28CBB, 0x7B66E8, 0x342B6B]
        case "Speaking": [0xE0F8FF, 0x69C9FF, 0x3A75E8, 0x1D2F6B]
        case "Thinking": [0xFFF3C4, 0xFBBF24, 0xD97706, 0xD97706]
        default: [0xDDD6EE, 0x8B82A6, 0x3A354A, 0x3A354A]
        }
        return values.map(RosePalette.color)
    }

    private func orb(phase: Double) -> some View {
        let gradient = colors
        let halo = gradient[1]
        let energy = (motion.enabled && status == "Listening") ? Double(min(1, max(0, level * 2.5))) : 0
        let breath = motion.enabled ? (1 - cos(phase)) / 2 : 0
        return ZStack {
            if !opaque {
                Circle()
                    .fill(halo.opacity(0.18))
                    .frame(width: 42, height: 42)
                    .shadow(color: halo.opacity(0.40), radius: 6)
                    .scaleEffect(1 + breath * 0.10 + energy * 0.12)
            }
            ZStack {
                Circle()
                    .fill(.radialGradient(stops: [
                        .init(color: gradient[0], location: 0),
                        .init(color: gradient[1], location: 0.38),
                        .init(color: gradient[2], location: 0.78),
                        .init(color: gradient[3], location: 1),
                    ], center: UnitPoint(x: 0.32, y: 0.30), startRadius: 0, endRadius: 30))
                if !opaque {
                    lobe(gradient[0], phase: phase, radius: 0.30)
                    lobe(gradient[2], phase: -phase * 0.68 + .pi, radius: 0.62)
                }
                Circle()
                    .strokeBorder(.linearGradient(colors: [.white.opacity(0.72), .clear, halo.opacity(0.35)],
                                                  startPoint: .topLeading, endPoint: .bottomTrailing), lineWidth: 1)
                Ellipse()
                    .fill(.linearGradient(colors: [.white.opacity(0.88), .clear],
                                          startPoint: .top, endPoint: .bottom))
                    .frame(width: 14, height: 5)
                    .rotationEffect(.degrees(-28))
                    .offset(x: -5, y: -8)
            }
            .frame(width: 34, height: 34)
            .clipShape(Circle())
            .scaleEffect(1 + breath * 0.045 + energy * 0.05)
        }
        .animation(motion.gentle, value: status)
    }

    private func lobe(_ color: Color, phase: Double, radius: Double) -> some View {
        Circle().fill(.radialGradient(
            colors: [color.opacity(0.30), .clear],
            center: UnitPoint(x: 0.5 + cos(phase) * 0.28, y: 0.5 + sin(phase) * 0.28),
            startRadius: 0, endRadius: 30 * radius
        ))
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
                let horizontal = ["LR", "RL"].contains(graph.direction.uppercased())
                let forward = horizontal ? from.center.x < to.center.x : from.center.y < to.center.y
                let start = horizontal
                    ? CGPoint(x: forward ? from.rect.maxX : from.rect.minX, y: from.center.y)
                    : CGPoint(x: from.center.x, y: forward ? from.rect.maxY : from.rect.minY)
                let end = horizontal
                    ? CGPoint(x: forward ? to.rect.minX : to.rect.maxX, y: to.center.y)
                    : CGPoint(x: to.center.x, y: forward ? to.rect.minY : to.rect.maxY)
                path.move(to: start)
                path.addLine(to: end)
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
                context.drawLayer { layer in
                    layer.clip(to: Path(roundedRect: rect.insetBy(dx: 4, dy: 2), cornerRadius: 6))
                    layer.draw(
                        Text(node.label).font(.caption2).foregroundStyle(.primary),
                        at: CGPoint(x: rect.midX, y: rect.midY),
                        anchor: .center
                    )
                }
            }
        }
        .background(
            RoundedRectangle(cornerRadius: 10, style: .continuous)
                .fill(Color.primary.opacity(0.04))
        )
    }
}

private struct WrappingRow: Layout {
    var spacing: CGFloat = 6
    var lineSpacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let maxWidth = proposal.width ?? .infinity
        var x: CGFloat = 0
        var y: CGFloat = 0
        var rowHeight: CGFloat = 0
        var usedWidth: CGFloat = 0
        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > 0, x + size.width > maxWidth {
                x = 0
                y += rowHeight + lineSpacing
                rowHeight = 0
            }
            usedWidth = max(usedWidth, x + size.width)
            rowHeight = max(rowHeight, size.height)
            x += size.width + spacing
        }
        return CGSize(width: min(usedWidth, maxWidth), height: y + rowHeight)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        var y = bounds.minY
        var rowHeight: CGFloat = 0
        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > bounds.minX, x + size.width > bounds.maxX {
                x = bounds.minX
                y += rowHeight + lineSpacing
                rowHeight = 0
            }
            subview.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
            rowHeight = max(rowHeight, size.height)
            x += size.width + spacing
        }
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

        let widestRank = buckets.values.map(\.count).max() ?? 1
        let columns = horizontal ? rankCount : widestRank
        let rows = horizontal ? widestRank : rankCount
        let columnWidth = max(1, (size.width - 16) / CGFloat(columns))
        let rowHeight = max(1, (size.height - 16) / CGFloat(rows))
        let nodeWidth = max(1, min(108, columnWidth - 10))
        let nodeHeight = max(1, min(36, rowHeight - 8))
        var frames: [String: NodeFrame] = [:]
        for rank in 0..<rankCount {
            let nodes = buckets[rank] ?? []
            for (index, node) in nodes.enumerated() {
                let column = horizontal ? rank : index
                let row = horizontal ? index : rank
                let x = 8 + CGFloat(column) * columnWidth + (columnWidth - nodeWidth) / 2
                let y = 8 + CGFloat(row) * rowHeight + (rowHeight - nodeHeight) / 2
                let rect = CGRect(x: x, y: y, width: nodeWidth, height: nodeHeight)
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
