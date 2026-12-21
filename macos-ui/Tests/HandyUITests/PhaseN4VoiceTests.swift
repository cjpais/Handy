import Foundation
import Testing
@testable import HandyUI

@Suite("Phase N4 voice UI state, permissions, approvals, and Mermaid")
struct PhaseN4VoiceTests {
    private let decoder = HandyJSON.decoder

    @Test @MainActor func previewIsTransientAndCannotOverwriteAFinalReply() throws {
        let voice = MainWindowModel().voice
        let event = try decoder.decode(UiEvent.self, from: Data("""
        {"type":"voice_draft","id":2,"text":"Прив"}
        """.utf8))
        guard case let .voiceDraft(id, text) = event else {
            Issue.record("Expected a streamed assistant draft")
            return
        }
        voice.uiState.active = true
        voice.uiState.transcript = [VoiceTranscriptItemDto(id: 1, role: "user", content: "Hi")]
        voice.receiveDraft(id: id, text: text)
        #expect(voice.reply?.content == "Прив")
        voice.receiveDraft(id: 2, text: "Привет")
        voice.receiveDraft(id: 1, text: "")
        #expect(voice.reply?.content == "Привет")
        #expect(voice.uiState.transcript.map(\.content) == ["Hi"])
        voice.receiveDraft(id: 2, text: "")
        #expect(voice.reply == nil)
        voice.uiState.transcript.append(VoiceTranscriptItemDto(id: 2, role: "assistant", content: "Final"))
        voice.receiveDraft(id: 2, text: "late")
        #expect(voice.reply == nil)
    }

    @Test func planHeadingAloneDoesNotOpenInsights() {
        var state = VoiceUiState.idle()
        state.planMarkdown = "# Voice Brainstorm Plan\n\n"
        #expect(!state.hasPlanContent)
        state.planMarkdown += "## Next Steps\n\n- Send report\n"
        #expect(state.hasPlanContent)
    }

    @Test func decodesVoiceUiStateTurnsPlanDiagramsHermesAndApprovals() throws {
        let json = """
        {
          "active": true,
          "active_microphone": "MacBook Microphone",
          "input_level": 0.42,
          "conversation_state": "listening",
          "mode": "pair_programming",
          "turn_count": 3,
          "provider_id": "openai",
          "model": "gpt-4.1",
          "t3_thread_id": "thread-9",
          "hermes_mode": "hybrid",
          "hermes_connected": true,
          "saved_hermes_mode": "hybrid",
          "saved_hermes_url": "http://127.0.0.1:8642",
          "saved_mode": "brainstorm",
          "saved_aec_mode": "web_rtc_aec3",
          "saved_t3_thread_id": "thread-9",
          "saved_provider_id": "openai",
          "saved_model": "gpt-4.1",
          "saved_workspace_path": "/tmp/work",
          "tts_state": "idle",
          "tts_speaking": false,
          "piper_available": true,
          "tts_model_path": "/models/piper.onnx",
          "plan_title": "Ship Voice Canvas",
          "plan_goal": "Native SwiftUI canvas",
          "plan_markdown": "# Ship Voice Canvas\\n\\n## Goal\\n\\nNative SwiftUI canvas\\n\\n## Next Steps\\n\\n- Wire approvals\\n- [x] Decode ui-state\\n",
          "handoff_markdown": "handoff",
          "plan_path": "/tmp/plan.md",
          "tasks": [
            {
              "task_id": "task-1",
              "label": "Run tests",
              "child_thread_id": "child-1",
              "work_state": "working",
              "summary": "Need permission",
              "announced": false,
              "progress": "waiting",
              "pending_approval": {
                "description": "Allow cargo test",
                "command": "cargo test",
                "choices": ["once", "session", "always", "deny"],
                "request_id": "approval-7"
              }
            }
          ],
          "diagrams": [
            {
              "id": "diag-1",
              "title": "Flow",
              "mermaid": "flowchart TD\\nA[Start] --> B[Stop]",
              "updated_at_ms": 1700000000000
            }
          ],
          "transcript": [
            {
              "id": 1,
              "role": "user",
              "content": "Hello",
              "interrupted": false,
              "tools_used": [],
              "timestamp_ms": 1700000000001
            },
            {
              "id": 2,
              "role": "assistant",
              "content": "Hi there",
              "interrupted": false,
              "tools_used": ["handy_voice_draw_diagram"],
              "timestamp_ms": 1700000000002
            }
          ],
          "last_error": null
        }
        """
        let state = try decoder.decode(VoiceUiState.self, from: Data(json.utf8))
        #expect(state.active)
        #expect(state.activeMicrophone == "MacBook Microphone")
        #expect(abs(state.inputLevel - 0.42) < 0.0001)
        #expect(state.conversationState == "listening")
        #expect(state.displayStatus == "Listening")
        #expect(state.mode == "pair_programming")
        #expect(state.turnCount == 3)
        #expect(state.hermesMode == "hybrid")
        #expect(state.hermesConnected)
        #expect(state.savedHermesUrl == "http://127.0.0.1:8642")
        #expect(state.piperAvailable)
        #expect(state.planTitle == "Ship Voice Canvas")
        #expect(state.diagrams.count == 1)
        #expect(state.diagrams[0].mermaid.contains("flowchart TD"))
        #expect(state.transcript.count == 2)
        #expect(state.transcript[0].isUser)
        #expect(state.transcript[1].toolsUsed == ["handy_voice_draw_diagram"])
        #expect(state.tasks.count == 1)
        #expect(state.pendingApprovals.count == 1)
        #expect(state.pendingApprovals[0].taskId == "task-1")
        #expect(state.pendingApprovals[0].approvalId == "approval-7")
        #expect(state.pendingApprovals[0].summary == "Allow cargo test")
        #expect(state.pendingApprovals[0].choices == ["once", "session", "always", "deny"])
        #expect(state.pendingApprovals[0].allowedDecisions == [.once, .session, .always, .deny])
        #expect(state.activeTasks.count == 1)
        #expect(state.planItems.contains(where: { $0.text == "Wire approvals" && !$0.done }))
        #expect(state.planItems.contains(where: { $0.text == "Decode ui-state" && $0.done }))
    }

    @Test func speakingAndPausedStatusFollowConversationAndTts() throws {
        var state = VoiceUiState.idle()
        #expect(state.displayStatus == "Off")

        state.active = true
        state.conversationState = "paused"
        #expect(state.displayStatus == "Paused")

        state.conversationState = "listening"
        state.ttsSpeaking = true
        #expect(state.displayStatus == "Speaking")

        state.ttsSpeaking = false
        state.conversationState = "thinking"
        #expect(state.displayStatus == "Thinking")
    }

    @Test func decodesPermissionsStatus() throws {
        let json = """
        {"accessibility":false,"microphone":"not_determined","onboarding_completed":false}
        """
        let status = try decoder.decode(PermissionsStatus.self, from: Data(json.utf8))
        #expect(status.accessibility == false)
        #expect(status.accessibilityLabel == "required")
        #expect(status.microphone == "not_determined")
        #expect(status.onboardingCompleted == false)
        #expect(!status.isReady)

        let granted = try decoder.decode(
            PermissionsStatus.self,
            from: Data(#"{"accessibility":true,"microphone":"authorized","onboarding_completed":true}"#.utf8)
        )
        #expect(granted.accessibilityLabel == "granted")
        #expect(granted.microphoneAuthorized)
        #expect(granted.isReady)

        let denied = try decoder.decode(
            PermissionsStatus.self,
            from: Data(#"{"accessibility":true,"microphone":"denied","onboarding_completed":false}"#.utf8)
        )
        #expect(denied.microphone == "denied")
        #expect(!denied.microphoneAuthorized)
        #expect(denied.needsOnboarding)

        let restricted = try decoder.decode(
            PermissionsStatus.self,
            from: Data(#"{"accessibility":true,"microphone":"restricted","onboarding_completed":true}"#.utf8)
        )
        #expect(restricted.microphoneBlocked)
        #expect(restricted.needsOnboarding)
        #expect(!granted.needsOnboarding)
    }

    @Test func hermesApprovalPayloadUsesWireDecisions() throws {
        for decision in HermesApprovalDecision.allCases {
            let data = try HermesApprovalRespondRequest.payload(
                taskId: "task-1",
                approvalId: "approval-7",
                decision: decision
            )
            let object = try JSONSerialization.jsonObject(with: data) as? [String: Any]
            #expect(object?["task_id"] as? String == "task-1")
            #expect(object?["approval_id"] as? String == "approval-7")
            #expect(object?["decision"] as? String == decision.rawValue)
        }

        #expect(HermesApprovalDecision.once.rawValue == "once")
        #expect(HermesApprovalDecision.session.rawValue == "session")
        #expect(HermesApprovalDecision.always.rawValue == "always")
        #expect(HermesApprovalDecision.deny.rawValue == "deny")

        let missingChoices = try decoder.decode(
            VoiceApprovalDto.self,
            from: Data(#"{"description":"Run","command":null,"request_id":"a1"}"#.utf8)
        )
        #expect(missingChoices.choices == ["once", "deny"])
        let pending = VoicePendingApproval(
            taskId: "t",
            approvalId: "a1",
            summary: "Run",
            command: nil,
            choices: missingChoices.choices,
            label: "Task"
        )
        #expect(pending.allowedDecisions == [.once, .deny])

        let encoded = try HandyJSON.encoder.encode(
            HermesApprovalRespondRequest(taskId: "t", approvalId: "a", decision: .session)
        )
        let decoded = try decoder.decode(HermesApprovalRespondRequest.self, from: encoded)
        #expect(decoded.decision == .session)
        #expect(decoded.taskId == "t")
        #expect(decoded.approvalId == "a")
    }

    @Test func mermaidParserExtractsFlowchartTdNodesAndEdges() {
        let source = """
        flowchart TD
          A[Start] --> B[Listen]
          B -->|speech| C[Think]
          C --> D
        """
        let graph = MermaidFlowchartParser.parse(source)
        #expect(graph.direction == "TD")
        #expect(graph.nodes.map(\.id) == ["A", "B", "C", "D"])
        #expect(graph.nodes.map(\.label) == ["Start", "Listen", "Think", "D"])
        #expect(graph.edges.count == 3)
        #expect(graph.edges[0] == MermaidEdge(from: "A", to: "B", label: nil))
        #expect(graph.edges[1] == MermaidEdge(from: "B", to: "C", label: "speech"))
        #expect(graph.edges[2] == MermaidEdge(from: "C", to: "D", label: nil))
    }

    @Test func mermaidParserExtractsGraphLrNodesAndEdges() {
        let source = """
        graph LR
          Start --> Decision
          Decision --> Done
        """
        let graph = MermaidFlowchartParser.parse(source)
        #expect(graph.direction == "LR")
        #expect(Set(graph.nodes.map(\.id)) == Set(["Start", "Decision", "Done"]))
        #expect(graph.edges.map(\.from) == ["Start", "Decision"])
        #expect(graph.edges.map(\.to) == ["Decision", "Done"])
    }

    @Test func decodesHermesHealthAndSessionSummaries() throws {
        let health = try decoder.decode(
            HermesHealthStatus.self,
            from: Data(#"{"ok":true,"version":"0.9.0","error":null}"#.utf8)
        )
        #expect(health.ok)
        #expect(health.version == "0.9.0")

        let sessions = try decoder.decode(
            [VoiceSessionRecordSummary].self,
            from: Data(
                """
                [{"id":"s1","filename":"s1.md","path":"/tmp/s1.md","title":"Plan","created_at_ms":1,"turn_count":4,"diagram_count":1,"mode":"brainstorm"}]
                """.utf8
            )
        )
        #expect(sessions.count == 1)
        #expect(sessions[0].turnCount == 4)
        #expect(sessions[0].mode == "brainstorm")
    }
}
