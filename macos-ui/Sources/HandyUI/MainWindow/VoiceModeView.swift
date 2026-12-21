import AppKit
import SwiftUI

private struct VoiceDiagramPreview: View, Equatable {
    let source: String

    var body: some View {
        MermaidCanvasView(document: MermaidDocument.cached(source))
    }
}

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
    var showingInsights = false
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
    private var refreshSequence: UInt64 = 0
    private var pendingRefresh: Task<Void, Never>?
    private var refreshQueued = false
    private var cursor: String?
    private var awaitingResync = false
    private(set) var loaded = false
    private(set) var reply: VoiceTranscriptItemDto?
    var insightsCollapsed = false
    var insightWidth: CGFloat = 300

    func receiveDraft(id: UInt64, text: String) {
        if text.isEmpty {
            if reply?.id == id { reply = nil }
        } else if (awaitingResync || id > (uiState.transcript.last?.id ?? 0)), id >= (reply?.id ?? 0) {
            reply = VoiceTranscriptItemDto(id: id, role: "assistant", content: text)
        }
    }

    func receiveChange(client: ControlApiClient, visible: Bool) {
        guard visible else { return }
        refreshQueued = true
        guard pendingRefresh == nil else { return }
        pendingRefresh = Task { [weak self] in
            guard let self else { return }
            defer { if !Task.isCancelled { pendingRefresh = nil } }
            while refreshQueued && !Task.isCancelled {
                let next = ContinuousClock.now + .milliseconds(50)
                refreshQueued = false
                await refresh(client: client)
                do { try await Task.sleep(until: next, clock: .continuous) } catch { return }
            }
        }
    }

    func resync(client: ControlApiClient, visible: Bool) {
        suspend()
        cursor = nil
        awaitingResync = true
        reply = nil
        receiveChange(client: client, visible: visible)
    }

    func suspend() {
        pendingRefresh?.cancel()
        pendingRefresh = nil
        refreshQueued = false
        refreshSequence &+= 1
    }

    func reload(client: ControlApiClient) async {
        await refresh(client: client)
        guard !Task.isCancelled, lastError == nil || loaded else { return }
        await loadSettings(client: client)
    }

    var currentDiagram: VoiceDiagramDto? {
        let diagrams = uiState.diagrams
        guard !diagrams.isEmpty else { return nil }
        let index = min(max(selectedDiagramIndex, 0), diagrams.count - 1)
        return diagrams[index]
    }

    func refresh(client: ControlApiClient) async {
        refreshSequence &+= 1
        let request = refreshSequence
        do {
            let update = try await client.getVoiceUiState(cursor: cursor)
            guard request == refreshSequence, !Task.isCancelled else { return }
            let state = update.applying(to: uiState)
            cursor = update.cursor
            awaitingResync = false
            let stopped = uiState.active && !state.active
            if !state.active || state.conversationState == "paused" || state.conversationState == "listening"
                || (state.transcript.last?.id ?? 0) >= (reply?.id ?? UInt64.max) {
                reply = nil
            }
            if uiState != state { uiState = state }
            loaded = true
            if selectedDiagramIndex >= state.diagrams.count {
                selectedDiagramIndex = max(state.diagrams.count - 1, 0)
            }
            lastError = state.lastError
            if stopped { sessions = try await client.listVoiceSessions(limit: 20) }
        } catch {
            guard request == refreshSequence, !Task.isCancelled else { return }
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
            if loaded { lastError = uiState.lastError }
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
    let client: ControlApiClient
    let connected: Bool

    var body: some View {
        HStack(spacing: 6) {
            if connected {
                hermesBadge
            } else {
                RosePillChip(text: t("Offline"), color: RoseGlass.amber)
            }
            Spacer(minLength: 2)
            VoiceSessionBrowser(model: model, client: client)
            RosePillChip(text: t.mode(model.hermesMode), color: .secondary)
                .layoutPriority(-1)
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
    let hud: HudState
    let visible: Bool
    @ViewState private var dragStartWidth: CGFloat?
    @FocusState private var composing: Bool

    @Environment(\.roseMotion) private var motion
    @Environment(\.colorScheme) private var scheme
    @Environment(\.accessibilityReduceTransparency) private var opaque
    private var palette: RosePalette { RosePalette(colorScheme: scheme, reduceTransparency: opaque) }

    init(client: ControlApiClient, model: VoiceModeModel, hud: HudState, visible: Bool) {
        self.client = client
        self.model = model
        self.hud = hud
        self.visible = visible
    }

    var body: some View {
        VStack(spacing: 0) {
            if let error = model.lastError, !error.isEmpty {
                errorBanner(error)
                Divider()
            }
            switch model.pane {
            case .canvas:
                if !model.loaded && model.lastError == nil && visible {
                    LibrarySkeleton()
                } else {
                    voiceCanvas
                }
            case .settings:
                voiceSettings
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .task(id: visible) {
            if visible { await model.reload(client: client) } else { model.suspend() }
        }
        .task(id: visible && model.uiState.active) {
            guard visible, model.uiState.active else { return }
            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(30)) } catch { return }
                await model.refresh(client: client)
            }
        }
        .onDisappear { model.suspend() }
    }

    private var hasPlan: Bool {
        model.uiState.hasPlanContent
    }

    private var runningTasks: [VoiceTaskDto] {
        model.uiState.activeTasks.filter { $0.pendingApproval == nil }
    }

    private var hasInsights: Bool {
        hasPlan || model.currentDiagram != nil || !runningTasks.isEmpty
    }

    private var voiceCanvas: some View {
        GeometryReader { geometry in
            let narrow = geometry.size.width < 700
            let compact = narrow || model.insightsCollapsed
            let available = hasInsights || !model.uiState.pendingApprovals.isEmpty
            let side = !compact && available
            let limit = min(500, geometry.size.width - 390)
            let width = min(model.insightWidth, limit)
            HStack(spacing: 0) {
                VStack(spacing: 10) {
                    conversationHeader(showToggle: !narrow && available)
                    if !side && !model.uiState.pendingApprovals.isEmpty {
                        ViewThatFits(in: .vertical) {
                            approvalBanner.fixedSize(horizontal: false, vertical: true)
                            ScrollView { approvalBanner }
                        }
                        .frame(maxHeight: geometry.size.height * 0.32)
                        .fixedSize(horizontal: false, vertical: true)
                    }
                    if !model.uiState.active && model.uiState.transcript.isEmpty {
                        VoiceStartView(model: model, client: client)
                    } else {
                        VoiceTranscriptView(model: model)
                        if model.uiState.active { composer }
                    }
                    if compact && hasInsights { insightSummary }
                }
                .padding(12)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                if side {
                    insightDivider(width: width, limit: limit)
                    insightPane(includeApprovals: true)
                        .frame(width: width)
                }
            }
            .animation(motion.reveal, value: model.uiState.pendingApprovals.first?.id)
            .onChange(of: compact && hasInsights) { _, available in
                if !available { model.showingInsights = false }
            }
        }
        .buttonStyle(RosePillButtonStyle())
    }

    private var insightSummary: some View {
        let items = model.uiState.planItems
        return HStack(spacing: 8) {
            Button { model.showingInsights.toggle() } label: {
                HStack(spacing: 6) {
                    if hasPlan {
                        Label(t("Live Plan"), systemImage: "checklist")
                        if !items.isEmpty {
                            Text("\(items.count(where: \.done))/\(items.count)")
                        }
                    }
                    if !model.uiState.diagrams.isEmpty {
                        Label("\(model.uiState.diagrams.count)", systemImage: "point.3.connected.trianglepath.dotted")
                            .accessibilityLabel(t("Diagram") + ": \(model.uiState.diagrams.count)")
                    }
                    if !runningTasks.isEmpty { Text(t("Active Tasks") + ": \(runningTasks.count)") }
                    Image(systemName: "chevron.up")
                }
                .font(.caption)
            }
            .buttonStyle(.plain)
            .popover(isPresented: $model.showingInsights) {
                insightPane(includeApprovals: false)
                    .frame(width: 350, height: 360)
                    .buttonStyle(RosePillButtonStyle())
            }
            Spacer()
            if hasPlan { sendPlanButton }
        }
        .padding(8)
        .modifier(RoseGlassCard())
    }

    private func insightDivider(width: CGFloat, limit: CGFloat) -> some View {
        Rectangle().fill(palette.hairline).frame(width: 1)
            .overlay {
                Color.clear.frame(width: 9).contentShape(Rectangle())
                    .onHover { inside in
                        if inside { NSCursor.resizeLeftRight.push() } else { NSCursor.pop() }
                    }
                    .gesture(DragGesture(minimumDistance: 1, coordinateSpace: .global)
                        .onChanged { value in
                            if dragStartWidth == nil { dragStartWidth = width }
                            model.insightWidth = max(265, min(limit, (dragStartWidth ?? width) - value.translation.width))
                        }
                        .onEnded { _ in dragStartWidth = nil })
                    .onTapGesture(count: 2) { model.insightWidth = 300 }
            }
            .accessibilityElement()
            .accessibilityLabel(t("Resize insights"))
            .accessibilityValue("\(Int(width)) pt")
            .accessibilityAdjustableAction { direction in
                model.insightWidth = min(limit, max(265, width + (direction == .increment ? 20 : -20)))
            }
    }

    private func conversationHeader(showToggle: Bool) -> some View {
        HStack(alignment: .center, spacing: 9) {
            StudioMeter(hud: hud, state: model.uiState)
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Text(model.appearance.strings(model.uiState.displayStatus))
                        .font(.headline)
                        .lineLimit(1)
                    if model.uiState.active, let start = model.uiState.startedAtMs, start > 0 {
                        RecordingElapsed(start: Date(timeIntervalSince1970: Double(start) / 1000))
                            .font(.caption.monospacedDigit())
                            .foregroundStyle(.secondary)
                            .fixedSize()
                            .accessibilityLabel(t("Session duration"))
                    }
                }
                Text(statusHint)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .minimumScaleFactor(0.85)
                    .help(statusHint)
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
                if showToggle {
                    Button {
                        withAnimation(motion.reveal) { model.insightsCollapsed.toggle() }
                    } label: {
                        Image(systemName: "sidebar.right")
                    }
                    .help(t(model.insightsCollapsed ? "Show insights" : "Hide insights") + " (⌘⌥I)")
                    .accessibilityLabel(t(model.insightsCollapsed ? "Show insights" : "Hide insights"))
                    .keyboardShortcut("i", modifiers: [.command, .option])
                }
            }
            .controlSize(.small)
            .fixedSize(horizontal: true, vertical: false)
        }
        .padding(12)
        .modifier(RoseGlassCard(tint: RoseGlass.rose, strength: model.uiState.active ? 0.07 : 0))
    }

    private var statusHint: String {
        if let mic = model.uiState.activeMicrophone, !mic.isEmpty, model.uiState.active {
            return t.mode(model.conversationMode) + " · " + mic
        }
        return t.mode(model.conversationMode) + " · " + t("Default Microphone")
    }

    private var composer: some View {
        HStack(spacing: 8) {
            TextField(t("Type a message"), text: draftBinding)
                .textFieldStyle(.plain)
                .focused($composing)
                .accessibilityLabel(t("Type a message"))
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
        .modifier(RoseGlassCard(highlighted: composing))
        .onChange(of: model.uiState.active, initial: true) { _, active in
            if active && !model.draft.isEmpty { composing = true }
        }
    }

    private var draftBinding: Binding<String> {
        Binding(
            get: { model.draft },
            set: { model.draft = $0 }
        )
    }

    // MARK: - Right pane

    private func insightPane(includeApprovals: Bool) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                if includeApprovals { approvalBanner }
                if !runningTasks.isEmpty { activeTasksSection.transition(motion.cardTransition) }
                if hasPlan { planSection }
                if model.currentDiagram != nil { diagramSection }
            }
            .padding(12)
            .animation(motion.reveal, value: model.uiState.activeTasks.map(\.id))
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    @ViewBuilder
    private var approvalBanner: some View {
        let approvals = model.uiState.pendingApprovals
        if let approval = approvals.first {
            approvalCard(approval, count: approvals.count)
                .id(approval.id)
                .transition(motion.cardTransition)
        }
    }

    private func approvalCard(_ approval: VoicePendingApproval, count: Int) -> some View {
        let gold = RosePalette.color(0xFBBF24)
        let shape = RoundedRectangle(cornerRadius: 11)
        return VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline, spacing: 6) {
                Label(t("Pending Approval") + " (\(count))", systemImage: "bolt.fill")
                    .help(approval.label)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                    .minimumScaleFactor(0.85)
                    .layoutPriority(1)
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
                    Button(decision == .once ? t("Allow") : decision == .session ? t("Session") : approvalButtonTitle(decision)) {
                        Task { await model.respond(to: approval, decision: decision, client: client) }
                    }
                    .help(approvalButtonTitle(decision))
                    .accessibilityLabel(approvalButtonTitle(decision))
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
            ForEach(runningTasks) { task in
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

    private var sendPlanButton: some View {
        Button(t("Send to T3") + " →") {
            Task { await model.sendPlan(client: client) }
        }
        .accessibilityLabel(t("Send Plan to T3"))
        .disabled(model.sendingPlan)
    }

    private var planSection: some View {
        let items = model.uiState.planItems
        return VStack(alignment: .leading, spacing: 8) {
            HStack {
                Text(model.uiState.planTitle.isEmpty ? t("Live Plan") : model.uiState.planTitle)
                    .font(.headline)
                Spacer()
                sendPlanButton
            }
            if !model.uiState.planGoal.isEmpty {
                Text(model.uiState.planGoal)
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            if items.isEmpty {
                if model.uiState.planGoal.isEmpty && !model.uiState.planMarkdown.isEmpty {
                    Text(model.uiState.planMarkdown)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                }
            } else {
                ForEach(items) { item in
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
                    .lineLimit(1)
                Spacer()
                if model.copiedDiagram { Text(t("Copied")).font(.caption) }
                if let diagram = model.currentDiagram {
                    MermaidExpandButton(diagram: diagram)
                }
                Menu {
                    if model.uiState.diagrams.count > 1 {
                        Picker(t("Diagram"), selection: diagramIndexBinding) {
                            ForEach(Array(model.uiState.diagrams.enumerated()), id: \.element.id) { index, diagram in
                                Text(diagram.title.isEmpty ? t("Diagram") + " \(index + 1)" : diagram.title)
                                    .tag(index)
                            }
                        }
                    }
                    Toggle(t("Source"), isOn: $model.showRawMermaid)
                    Button(t("Copy Source")) { model.copyDiagramSource() }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .accessibilityLabel(t("Diagram"))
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
                    VoiceDiagramPreview(source: diagram.mermaid)
                        .equatable()
                        .frame(height: 118)
                }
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
            Button(t("Retry")) { Task { await model.reload(client: client) } }
                .buttonStyle(RosePillButtonStyle())
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
    }
}

private struct StudioMeter: View {
    let hud: HudState
    let state: VoiceUiState
    @Environment(\.roseSuspended) private var suspended

    var body: some View {
        VoiceOrbView(level: suspended || !state.active ? 0 : hud.micRMS,
                     status: state.displayStatus)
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
        Group {
            if motion.enabled && !isSilent {
                TimelineView(.animation(minimumInterval: 1.0 / 30)) { timeline in
                    orb(phase: timeline.date.timeIntervalSinceReferenceDate * 2)
                }
            } else {
                orb(phase: 0)
            }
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

