import Foundation
import Testing
@testable import HandyUI

@Suite("Voice Studio state, permissions, and approvals")
struct VoiceModeTests {
    private let decoder = HandyJSON.decoder

    @Test @MainActor func previewIsTransientAndCannotOverwriteAFinalReply() throws {
        let voice = MainWindowModel().voice
        let event = try decoder.decode(UiEvent.self, from: Data(#"{"type":"voice_draft","id":2,"text":"Прив"}"#.utf8))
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

    @Test func incrementalStateRetainsUnchangedSectionsAndTrimsExpiredTurns() throws {
        func update(_ json: String) throws -> VoiceUiUpdate {
            try decoder.decode(VoiceUiUpdate.self, from: Data(json.utf8))
        }
        let initial = try update("""
        {"active":true,"plan_markdown":"plan","handoff_markdown":"handoff",
         "tasks":[{"task_id":"a","label":"work","work_state":"working"}],
         "transcript":[{"id":1,"role":"user","content":"hi"},{"id":2,"role":"assistant","content":"ok"}]}
        """).applying(to: .idle())
        let status = try update(#"{"active":true,"conversation_state":"paused","transcript_from":1,"transcript":[]}"#)
            .applying(to: initial)
        #expect(status.conversationState == "paused")
        #expect(status.transcript == initial.transcript)
        #expect(status.tasks.first?.taskId == "a")
        #expect(status.handoffMarkdown == "handoff")
        let next = try update("""
        {"transcript_from":2,"transcript":[{"id":3,"role":"user","content":"next"}],"tasks":[]}
        """).applying(to: status)
        #expect(next.transcript.map(\.id) == [2, 3])
        #expect(next.tasks.isEmpty)
        #expect(next.planMarkdown == "plan")
        let reset = try update(#"{"transcript":[],"diagrams":[],"tasks":[]}"#).applying(to: next)
        #expect(reset.transcript.isEmpty)
        #expect(reset.planMarkdown.isEmpty)
    }

    @Test func planHeadingAloneDoesNotOpenInsights() {
        var state = VoiceUiState.idle()
        state.planMarkdown = "# Voice Brainstorm Plan\n\n"
        #expect(!state.hasPlanContent)
        state.planMarkdown += "## Next Steps\n\n- Send report\n"
        #expect(state.hasPlanContent)
    }

    @Test func derivesPendingApprovalsActiveTasksAndPlanItemsFromVoiceState() throws {
        let json = """
        {
          "active": true,
          "conversation_state": "listening",
          "mode": "pair_programming",
          "plan_markdown": "# Ship Voice Canvas\\n\\n## Next Steps\\n\\n- Wire approvals\\n- [x] Decode ui-state\\n",
          "tasks": [
            {
              "task_id": "task-1",
              "label": "Run tests",
              "work_state": "working",
              "summary": "Need permission",
              "pending_approval": {
                "description": "Allow cargo test",
                "command": "cargo test",
                "choices": ["once", "session", "always", "deny"],
                "request_id": "approval-7"
              }
            }
          ]
        }
        """
        let state = try decoder.decode(VoiceUiState.self, from: Data(json.utf8))
        #expect(state.displayStatus == "Listening")
        #expect(state.activeTasks.count == 1)
        #expect(state.pendingApprovals.count == 1)
        #expect(state.pendingApprovals[0].approvalId == "approval-7")
        #expect(state.pendingApprovals[0].allowedDecisions == [.once, .session, .always, .deny])
        #expect(state.planItems.contains(where: { $0.text == "Wire approvals" && !$0.done }))
        #expect(state.planItems.contains(where: { $0.text == "Decode ui-state" && $0.done }))
    }

    @Test func speakingAndPausedStatusFollowConversationAndTts() {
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

    @Test func permissionsReadinessAndOnboardingRequirements() throws {
        let pending = try decoder.decode(
            PermissionsStatus.self,
            from: Data(#"{"accessibility":false,"microphone":"not_determined","onboarding_completed":false}"#.utf8)
        )
        #expect(!pending.isReady)
        #expect(pending.needsOnboarding)

        let granted = try decoder.decode(
            PermissionsStatus.self,
            from: Data(#"{"accessibility":true,"microphone":"authorized","onboarding_completed":true}"#.utf8)
        )
        #expect(granted.isReady)
        #expect(!granted.needsOnboarding)

        let restricted = try decoder.decode(
            PermissionsStatus.self,
            from: Data(#"{"accessibility":true,"microphone":"restricted","onboarding_completed":true}"#.utf8)
        )
        #expect(restricted.microphoneBlocked)
        #expect(restricted.needsOnboarding)
    }

    @Test func hermesApprovalPayloadUsesWireDecisionsAndDefaultsMissingChoices() throws {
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

        let missingChoices = try decoder.decode(
            VoiceApprovalDto.self,
            from: Data(#"{"description":"Run","command":null,"request_id":"a1"}"#.utf8)
        )
        let pending = VoicePendingApproval(
            taskId: "t",
            approvalId: "a1",
            summary: "Run",
            command: nil,
            choices: missingChoices.choices,
            label: "Task"
        )
        #expect(pending.allowedDecisions == [.once, .deny])
    }
}
