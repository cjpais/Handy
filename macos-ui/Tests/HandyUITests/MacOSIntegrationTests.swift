import Foundation
import Testing
import UserNotifications
@testable import HandyUI

@MainActor
@Suite("macOS integration")
struct MacOSIntegrationTests {
    private func parse(_ string: String) throws -> HandyDeepLink? {
        let url = try #require(URL(string: string))
        return HandyDeepLink.parse(url)
    }

    @Test func parsesDeepLinksForSectionsAndActions() throws {
        #expect(try parse("handy://history") == .openSection(.history))
        #expect(try parse("HANDY://Meetings") == .openSection(.meetings))
        #expect(try parse("Handy:///models") == .openSection(.models))
        #expect(try parse("handy://voice") == .openSection(.voiceMode))
        #expect(try parse("handy://voice-mode") == .openSection(.voiceMode))
        #expect(try parse("handy://settings") == .openSection(.general))
        #expect(try parse("handy://general") == .openSection(.general))
        #expect(try parse("handy://post-processing") == .openSection(.postProcessing))
        #expect(try parse("handy://automation") == .openSection(.automation))
        #expect(try parse("handy://advanced") == .openSection(.advanced))
        #expect(try parse("handy://debug") == .openSection(.debug))
        #expect(try parse("handy://about") == .openSection(.about))
        #expect(try parse("handy://transcribe") == .toggleDictation)
        #expect(try parse("handy://dictate") == .toggleDictation)
        #expect(try parse("handy://toggle-translation") == .toggleTranslation)
        #expect(try parse("handy://toggle-pause") == .togglePostProcessPause)
        #expect(try parse("handy://copy-last") == .copyLastTranscript)
    }

    @Test func deepLinksRequireConfirmationOnlyForActions() {
        let sections: [HandyDeepLink] = [
            .openSection(.history), .openSection(.meetings), .openSection(.models),
            .openSection(.voiceMode), .openSection(.general), .openSection(.postProcessing),
            .openSection(.automation), .openSection(.advanced), .openSection(.debug), .openSection(.about),
        ]
        for link in sections {
            #expect(!link.requiresConfirmation)
            #expect(link.confirmationDescription.isEmpty)
        }
        let actions: [HandyDeepLink] = [
            .toggleDictation, .toggleTranslation, .togglePostProcessPause, .copyLastTranscript,
        ]
        for link in actions {
            #expect(link.requiresConfirmation)
            #expect(!link.confirmationDescription.isEmpty)
        }
    }

    @Test func notificationCategoriesExposeApprovalAndTranscriptionActions() throws {
        let categories = HandyNotificationManager.makeCategories()
        let hermes = try #require(categories.first {
            $0.identifier == HandyNotificationManager.hermesCategoryIdentifier
        })
        #expect(hermes.actions.map(\.identifier) == [
            HandyNotificationManager.approveActionIdentifier,
            HandyNotificationManager.denyActionIdentifier,
        ])
        let deny = try #require(hermes.actions.first {
            $0.identifier == HandyNotificationManager.denyActionIdentifier
        })
        #expect(deny.options.contains(.destructive))

        let transcription = try #require(categories.first {
            $0.identifier == HandyNotificationManager.transcriptionCategoryIdentifier
        })
        #expect(transcription.actions.map(\.identifier) == [
            HandyNotificationManager.openHistoryActionIdentifier,
            HandyNotificationManager.copyTranscriptActionIdentifier,
        ])
        let openHistory = try #require(transcription.actions.first {
            $0.identifier == HandyNotificationManager.openHistoryActionIdentifier
        })
        #expect(openHistory.options.contains(.foreground))
    }

    @Test func notificationManagerDeduplicatesPendingApprovals() {
        let manager = HandyNotificationManager()
        #expect(manager.claimApprovalNotification("approval-1"))
        #expect(!manager.claimApprovalNotification("approval-1"))
        #expect(!manager.claimApprovalNotification("   "))
        manager.notifyHermesApproval(taskId: "task-1", approvalId: "approval-2", summary: "Run command")
        manager.notifyHermesApproval(taskId: "task-1", approvalId: "approval-2", summary: "Run command")
        #expect(manager.notifiedApprovalIds == ["approval-1", "approval-2"])
        #expect(manager.claimTranscriptionNotification(7))
        #expect(!manager.claimTranscriptionNotification(7))
    }

    @Test func rejectsUnknownOrForeignDeepLinks() throws {
        #expect(try parse("handy://unknown") == nil)
        #expect(try parse("https://history") == nil)
        #expect(try parse("handy:///") == nil)
    }

    @Test func filtersAndDeduplicatesSupportedAudioPaths() throws {
        let supported = [
            URL(fileURLWithPath: "/tmp/alpha.wav"),
            URL(fileURLWithPath: "/tmp/beta.M4A"),
            URL(fileURLWithPath: "/tmp/gamma.flac"),
        ]
        #expect(
            HandyAudioDrop.filterSupportedAudioPaths(supported)
                == ["/tmp/alpha.wav", "/tmp/beta.M4A", "/tmp/gamma.flac"]
        )

        let remote = try #require(URL(string: "https://example.com/remote.wav"))
        let mixed = [
            URL(fileURLWithPath: "/tmp/notes.txt"),
            URL(fileURLWithPath: "/tmp/voice.mp3"),
            URL(fileURLWithPath: "/tmp/./voice.mp3"),
            remote,
        ]
        #expect(HandyAudioDrop.filterSupportedAudioPaths(mixed) == ["/tmp/voice.mp3"])
        #expect(HandyAudioDrop.filterSupportedAudioPaths([]).isEmpty)
    }

    @Test func statusIconReflectsPausedAndRecordingStates() {
        #expect(HandyStatusIcon.symbolName(paused: false, recording: false) == "waveform")
        #expect(HandyStatusIcon.symbolName(paused: true, recording: false) == "waveform.slash")
        #expect(HandyStatusIcon.symbolName(paused: false, recording: true) == "waveform.circle.fill")
        #expect(HandyStatusIcon.symbolName(paused: true, recording: true) == "waveform.circle.fill")
    }

    @Test func mainWindowFrameAutosaveNameIsConfigured() {
        #expect(!MainWindowController.frameAutosaveName.isEmpty)
    }

    @Test func meetingShareTextUsesLocalizedHeadings() throws {
        let record = try JSONDecoder().decode(
            MeetingRecord.self,
            from: Data("""
            {
              "history_id": 1,
              "title": "Sync",
              "source_name": "sync",
              "transcript": "",
              "speaker_names": {},
              "speaker_error": false,
              "notes_error": false,
              "speaker_running": false,
              "notes_running": false,
              "notes": {
                "summary": "Summary",
                "decisions": ["Ship it"],
                "action_items": ["Test it"]
              }
            }
            """.utf8)
        )
        let text = record.shareableNotesText(decisionsTitle: "Решения", actionItemsTitle: "Задачи")
        #expect(text.contains("Решения:\n• Ship it"))
        #expect(text.contains("Задачи:\n• Test it"))
        #expect(!text.contains("Decisions"))
        #expect(!text.contains("Action Items"))
    }
}
