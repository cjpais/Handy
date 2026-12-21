import Foundation
import Testing
@testable import HandyUI

struct DictationSettingsTests {
    @Test func missingFieldsUseRustDefaults() throws {
        let settings = try decode("{}")
        #expect(!settings.audioDuckingEnabled)
        #expect(settings.audioDuckingLevel == 0.2)
        #expect(!settings.muteWhileRecording)
        #expect(!settings.pauseMediaWhileRecording)
        #expect(!settings.midRecordingPartialSend)
        #expect(settings.partialSendPauseMs == 1200)
        #expect(settings.customFillerWords == nil)
        #expect(settings.editModePrompt.hasSuffix("without commentary, labels, or added Markdown wrappers."))
        #expect(!settings.contextAwarePostProcessing)
        #expect(!settings.includeRecentHistoryContext)
        #expect(!settings.sttHttpEnabled)
        #expect(!settings.hasSttHttpApiKey)
    }

    @Test func customFillerListsDistinguishResetFromEmpty() throws {
        #expect(try decode(#"{"custom_filler_words":null}"#).customFillerWords == nil)
        #expect(try decode(#"{"custom_filler_words":[]}"#).customFillerWords == [])
        #expect(DictationSettingsState.fillerPatch(nil) == ["custom_filler_words": .null])
        #expect(DictationSettingsState.fillerPatch(" \n") == ["custom_filler_words": .array([])])
        #expect(DictationSettingsState.fillerPatch(" um\r\n\n вы знаете ") ==
                ["custom_filler_words": .array([.string("um"), .string("вы знаете")])])
    }

    @Test func contextDoesNotImplyHistoryConsent() {
        #expect(DictationSettingsState.contextPatch(true) == [
            "context_aware_post_processing": .bool(true), "include_recent_history_context": .bool(false),
        ])
        #expect(DictationSettingsState.contextPatch(false) == [
            "context_aware_post_processing": .bool(false), "include_recent_history_context": .bool(false),
        ])
    }

    @Test func destinationAndCredentialChangesUseTheOriginalConfiguration() throws {
        let saved = try decode(#"{"stt_http_endpoint":"https://one.test/v1","stt_http_api_key":"[REDACTED]"}"#)
        #expect(saved.hasSttHttpApiKey)
        let encodedSettings = try JSONEncoder().encode(saved)
        #expect(!String(decoding: encodedSettings, as: UTF8.self).contains("[REDACTED]"))

        var edit = HTTPSTTEdit(saved)
        edit.draft.enabled = true
        edit.draft.endpoint = " https://two.test/api/v1/ "
        #expect(edit.draft.destination?.string == "https://two.test/api/v1/audio/transcriptions")
        #expect(!edit.draft.retainsKey(from: saved))
        #expect(try edit.patch(current: saved) == [
            "stt_http_enabled": .bool(true),
            "stt_http_endpoint": .string("https://two.test/api/v1/"),
            "if_stt_http": .object(["enabled": .bool(false), "endpoint": .string("https://one.test/v1")]),
        ])
        edit.draft.credential = .replace(" new-key ")
        #expect(try edit.patch(current: saved)["stt_http_api_key"] == .string("new-key"))
        edit.draft.credential = .clear
        #expect(try edit.patch(current: saved)["stt_http_api_key"] == .string(""))
        edit.draft.credential = .replace(" [REDACTED] ")
        #expect(throws: HTTPSTTEdit.SaveError.redactedCredential) { try edit.patch(current: saved) }
        edit.draft.endpoint = "https://one.test:443/v2"
        #expect(edit.draft.retainsKey(from: saved))
    }

    @Test func modelOnlyEditsSendOnlyTheModelAndStopOnConfigurationConflicts() throws {
        let saved = try decode(#"{"stt_http_enabled":true,"stt_http_endpoint":"https://one.test/v1"}"#)
        var edit = HTTPSTTEdit(saved)
        edit.draft.model = " whisper "
        #expect(try edit.patch(current: saved) == [
            "stt_http_model": .string("whisper"),
            "if_stt_http": .object(["enabled": .bool(true), "endpoint": .string("https://one.test/v1")]),
        ])

        let disabled = try decode(#"{"stt_http_enabled":false,"stt_http_endpoint":"https://one.test/v1"}"#)
        let moved = try decode(#"{"stt_http_enabled":true,"stt_http_endpoint":"https://one.test/v2"}"#)
        for current in [disabled, moved] {
            #expect(throws: HTTPSTTEdit.SaveError.configurationChanged) { try edit.patch(current: current) }
        }
        edit.draft.model = edit.original.model
        edit.draft.credential = .replace("new-key")
        #expect(throws: HTTPSTTEdit.SaveError.configurationChanged) { try edit.patch(current: moved) }

        let newerModel = try decode(#"{"stt_http_enabled":true,"stt_http_endpoint":"https://one.test/v1","stt_http_model":"newer"}"#)
        #expect(try edit.patch(current: newerModel) == [
            "stt_http_api_key": .string("new-key"),
            "if_stt_http": .object(["enabled": .bool(true), "endpoint": .string("https://one.test/v1")]),
        ])
    }

    @Test func invalidSavedEndpointAllowsClearingTheKeyWithOrWithoutDisabling() throws {
        let saved = try decode(#"{"stt_http_enabled":true,"stt_http_endpoint":"invalid","stt_http_api_key":"[REDACTED]"}"#)
        let precondition: JSONValue = .object(["enabled": .bool(true), "endpoint": .string("invalid")])
        var edit = HTTPSTTEdit(saved)
        edit.draft.enabled = false
        #expect(try edit.patch(current: saved) == [
            "stt_http_enabled": .bool(false), "if_stt_http": precondition,
        ])
        edit.draft.credential = .clear
        #expect(try edit.patch(current: saved) == [
            "stt_http_enabled": .bool(false), "stt_http_api_key": .string(""), "if_stt_http": precondition,
        ])
        edit.draft.enabled = true
        #expect(try edit.patch(current: saved) == [
            "stt_http_api_key": .string(""), "if_stt_http": precondition,
        ])
        edit.draft.endpoint = "different-invalid-endpoint"
        #expect(throws: HTTPSTTEdit.SaveError.invalidEndpoint) { try edit.patch(current: saved) }
    }

    @Test func rejectsUnsafeURLsAndRequiresConfirmationForRemotePlainHTTP() throws {
        let saved = try decode("{}")
        var edit = HTTPSTTEdit(saved)
        edit.draft.enabled = true
        for endpoint in ["", "relative", "ftp://host", "https://user:password@host", "https://host/#", "https://host:65536"] {
            edit.draft.endpoint = endpoint
            #expect(throws: HTTPSTTEdit.SaveError.invalidEndpoint) { try edit.patch(current: saved) }
        }
        edit.draft.endpoint = "http://stt.test/inference?version=2"
        let confirmation = HTTPSTTEdit.SaveError.confirmationRequired(edit.draft.endpoint)
        #expect(throws: confirmation) { try edit.patch(current: saved) }
        #expect(throws: confirmation) {
            try edit.patch(current: saved, confirmedDestination: "http://other.test")
        }
        #expect(try edit.patch(current: saved, confirmedDestination: edit.draft.endpoint)["stt_http_enabled"] == .bool(true))
        edit.draft.enabled = false
        #expect(throws: confirmation) { try edit.patch(current: saved) }
        edit.draft.credential = .replace("new-key")
        #expect(throws: HTTPSTTEdit.SaveError.insecureCredential) { try edit.patch(current: saved) }
        for endpoint in ["http://localhost:8080", "http://127.0.0.2", "http://[::1]", "http://[::ffff:127.0.0.1]"] {
            edit.draft.endpoint = endpoint
            #expect(try edit.patch(current: saved)["stt_http_api_key"] == .string("new-key"))
        }
    }

    @Test func clearingAKeyThatBlocksRemoteHTTPUploadsRequiresConfirmationUnlessDisabling() throws {
        let saved = try decode(#"{"stt_http_enabled":true,"stt_http_endpoint":"http://stt.test","stt_http_api_key":"[REDACTED]"}"#)
        var edit = HTTPSTTEdit(saved)
        edit.draft.credential = .clear
        #expect(throws: HTTPSTTEdit.SaveError.confirmationRequired("http://stt.test/v1/audio/transcriptions")) {
            try edit.patch(current: saved)
        }
        edit.draft.enabled = false
        #expect(try edit.patch(current: saved)["stt_http_api_key"] == .string(""))
    }

    private func decode(_ json: String) throws -> ExtendedSettings {
        try HandyJSON.decoder.decode(ExtendedSettings.self, from: Data(json.utf8))
    }
}
