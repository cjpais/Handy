import Foundation
import Testing
@testable import HandyUI

@Suite("Automation profiles and commands")
struct AutomationTests {
    @MainActor
    @Test func renamingProfilePreservesExistingOverrides() throws {
        let profile = try HandyJSON.decoder.decode(AppProfile.self, from: Data("""
        {"id":"work","name":"Work","enabled":false,"app_bundle_ids":["com.example.App"],
         "app_name_patterns":["Name, Inc."],"selected_language":"ru","post_process_enabled":false,
         "post_process_prompt_id":"p1","custom_words":["Last, First"],"auto_submit":true,
         "selected_model":"local","post_process_provider_id":"custom","formatting_prompt":"Keep punctuation.",
         "privacy_mode_ram_only":true,"redact_secrets_before_llm":false,
         "context_aware_post_processing":false,"include_recent_history_context":false,
         "voice_commands_enabled":true}
        """.utf8))
        let state = AutomationState()
        state.openProfile(profile)
        state.profileDraft.name = " Edited "
        var expected = profile
        expected.name = "Edited"
        let encoded = try HandyJSON.encoder.encode(state.profileToSave())
        #expect(try HandyJSON.decoder.decode(AppProfile.self, from: encoded) == expected)
    }

    @Test func legacySettingsInheritAndCommandsDefaultOff() throws {
        let profile = try HandyJSON.decoder.decode(AppProfile.self, from: Data(#"{"id":"old","name":"Old"}"#.utf8))
        #expect(profile.enabled)
        #expect(profile.selectedModel == nil)
        #expect(profile.voiceCommandsEnabled == nil)
        let settings = try HandyJSON.decoder.decode(ExtendedSettings.self, from: Data("{}".utf8))
        #expect(!settings.voiceCommandsEnabled)
        let snippet = try HandyJSON.decoder.decode(VoiceSnippet.self, from: Data(#"{"id":"old"}"#.utf8))
        #expect(!snippet.commandOnly)
    }

    @Test func presetsSupplyEditableMatchesAndLocalizedFormatting() {
        let ru = L10n(language: .ru)
        for preset in AppProfilePreset.allCases {
            let profile = preset.profile(id: "preset", strings: ru)
            #expect(!profile.appBundleIds.isEmpty)
            #expect(profile.autoSubmit == false)
            if preset == .terminal {
                #expect(profile.privacyModeRamOnly == true)
                #expect(profile.voiceCommandsEnabled == false)
                #expect(profile.postProcessEnabled == false)
            } else {
                #expect(profile.postProcessEnabled == true)
                #expect(profile.formattingPrompt?.contains(where: { $0 >= "а" && $0 <= "я" }) == true)
            }
        }
    }
}
