import Foundation
import Testing
@testable import HandyUI

@Suite("Phase N3 post-processing, automation, advanced, debug, and about payloads")
struct PhaseN3ViewsTests {
    private let decoder = HandyJSON.decoder

    // MARK: - Editor status

    @Test func decodesEditorStatusWithServiceAndFallback() throws {
        let running = """
        {
          "native_editor_enabled": true,
          "compat_port": 61966,
          "compat_running": true,
          "service_running": true,
          "bound_port": 61966,
          "editor": {
            "active": "Qwen3-4B-Instruct-2507-4bit",
            "prompt_backend": "opencode",
            "post_process_backend": "local",
            "opencode_model": "grok-code",
            "mlx_bytes": 0,
            "cache_bytes": 4096,
            "ticket_enabled": true
          }
        }
        """
        let status = try decoder.decode(NativeEditorStatus.self, from: Data(running.utf8))
        #expect(status.nativeEditorEnabled)
        #expect(status.compatPort == 61966)
        #expect(status.compatRunning)
        #expect(status.serviceRunning)
        #expect(status.boundPort == 61966)
        #expect(status.displayPort == 61966)
        #expect(status.badgeText == "Running on :61966")
        #expect(status.backendName == "opencode")
        #expect(status.editor?.active == "Qwen3-4B-Instruct-2507-4bit")
        #expect(status.editor?.promptBackend == "opencode")
        #expect(status.editor?.postProcessBackend == "local")
        #expect(status.editor?.opencodeModel == "grok-code")
        #expect(status.editor?.mlxBytes == 0)
        #expect(status.editor?.cacheBytes == 4096)
        #expect(status.editor?.ticketEnabled == true)

        let fallback = try decoder.decode(
            NativeEditorStatus.self,
            from: Data(
                #"{"native_editor_enabled":false,"compat_port":61966,"compat_running":false,"service_running":false}"#.utf8
            )
        )
        #expect(fallback.editor == nil)
        #expect(fallback.boundPort == nil)
        #expect(fallback.badgeText == "Disabled")
        #expect(fallback.backendName == nil)
    }

    // MARK: - Prompts

    @Test func decodesPromptsPayload() throws {
        let json = """
        {
          "prompts": [
            {
              "id": "default_improve_transcriptions",
              "name": "Improve Transcriptions",
              "prompt": "Clean the transcript."
            },
            {
              "id": "prompt_abc",
              "name": "Email",
              "prompt": "Rewrite as an email."
            }
          ],
          "selected_prompt_id": "prompt_abc"
        }
        """
        let response = try decoder.decode(PromptsResponse.self, from: Data(json.utf8))
        #expect(response.prompts.count == 2)
        #expect(response.prompts[0].id == "default_improve_transcriptions")
        #expect(response.prompts[0].name == "Improve Transcriptions")
        #expect(response.prompts[1].id == "prompt_abc")
        #expect(response.prompts[1].prompt == "Rewrite as an email.")
        #expect(response.selectedPromptId == "prompt_abc")

        let empty = try decoder.decode(PromptsResponse.self, from: Data("{}".utf8))
        #expect(empty.prompts.isEmpty)
        #expect(empty.selectedPromptId == nil)
    }

    @Test func promptUpsertRequestEncodesOptionalFields() throws {
        let create = PromptUpsertRequest(name: "Notes", prompt: "Summarize.")
        let createData = try HandyJSON.encoder.encode(create)
        let createObject = try JSONSerialization.jsonObject(with: createData) as? [String: Any]
        #expect(createObject?["name"] as? String == "Notes")
        #expect(createObject?["prompt"] as? String == "Summarize.")
        #expect(createObject?["id"] == nil)
        #expect(createObject?["select"] == nil)

        let select = PromptUpsertRequest(id: "prompt_abc", name: "Email", prompt: "Body", select: true)
        let selectData = try HandyJSON.encoder.encode(select)
        let selectObject = try JSONSerialization.jsonObject(with: selectData) as? [String: Any]
        #expect(selectObject?["id"] as? String == "prompt_abc")
        #expect(selectObject?["select"] as? Bool == true)
    }

    // MARK: - Replacements

    @Test func decodesReplacementsPayload() throws {
        let json = """
        [
          {
            "id": "rule_1",
            "pattern": "open ai",
            "replacement": "OpenAI",
            "is_regex": false,
            "case_sensitive": false,
            "enabled": true
          },
          {
            "id": "rule_2",
            "pattern": "handy[0-9]+",
            "replacement": "Handy",
            "is_regex": true,
            "case_sensitive": true,
            "enabled": false
          }
        ]
        """
        let rules = try decoder.decode([ReplacementRule].self, from: Data(json.utf8))
        #expect(rules.count == 2)
        #expect(rules[0].id == "rule_1")
        #expect(rules[0].pattern == "open ai")
        #expect(rules[0].replacement == "OpenAI")
        #expect(!rules[0].isRegex)
        #expect(!rules[0].caseSensitive)
        #expect(rules[0].enabled)
        #expect(rules[1].isRegex)
        #expect(rules[1].caseSensitive)
        #expect(!rules[1].enabled)

        let defaults = try decoder.decode(
            ReplacementRule.self,
            from: Data(#"{"id":"rule_3","pattern":"a","replacement":"b"}"#.utf8)
        )
        #expect(!defaults.isRegex)
        #expect(!defaults.caseSensitive)
        #expect(defaults.enabled)

        let request = ReplacementRule(
            id: "rule_4",
            pattern: "teh",
            replacement: "the",
            isRegex: false,
            caseSensitive: true,
            enabled: true
        )
        let requestData = try HandyJSON.encoder.encode(request)
        let requestObject = try JSONSerialization.jsonObject(with: requestData) as? [String: Any]
        #expect(requestObject?["is_regex"] as? Bool == false)
        #expect(requestObject?["case_sensitive"] as? Bool == true)
        #expect(requestObject?["enabled"] as? Bool == true)
    }

    // MARK: - Snippets

    @Test func decodesSnippetsPayload() throws {
        let json = """
        [
          {
            "id": "snippet_1",
            "trigger": "my email",
            "expansion": "gleb@example.com",
            "enabled": true
          },
          {
            "id": "snippet_2",
            "trigger": "sign off",
            "expansion": "Best regards,",
            "enabled": false
          }
        ]
        """
        let snippets = try decoder.decode([VoiceSnippet].self, from: Data(json.utf8))
        #expect(snippets.count == 2)
        #expect(snippets[0].id == "snippet_1")
        #expect(snippets[0].trigger == "my email")
        #expect(snippets[0].expansion == "gleb@example.com")
        #expect(snippets[0].enabled)
        #expect(snippets[1].id == "snippet_2")
        #expect(!snippets[1].enabled)
    }

    // MARK: - Profiles

    @Test func decodesProfilesPayload() throws {
        let json = """
        [
          {
            "id": "profile_1",
            "name": "Mail",
            "enabled": true,
            "app_bundle_ids": ["com.apple.mail"],
            "app_name_patterns": ["Mail"],
            "selected_language": "en",
            "post_process_enabled": true,
            "post_process_prompt_id": "prompt_email",
            "custom_words": ["Handy"],
            "auto_submit": false
          },
          {
            "id": "profile_2",
            "name": "Terminal",
            "enabled": false,
            "app_bundle_ids": [],
            "app_name_patterns": ["Terminal"],
            "custom_words": []
          }
        ]
        """
        let profiles = try decoder.decode([AppProfile].self, from: Data(json.utf8))
        #expect(profiles.count == 2)
        #expect(profiles[0].id == "profile_1")
        #expect(profiles[0].name == "Mail")
        #expect(profiles[0].enabled)
        #expect(profiles[0].appBundleIds == ["com.apple.mail"])
        #expect(profiles[0].appNamePatterns == ["Mail"])
        #expect(profiles[0].selectedLanguage == "en")
        #expect(profiles[0].postProcessEnabled == true)
        #expect(profiles[0].postProcessPromptId == "prompt_email")
        #expect(profiles[0].customWords == ["Handy"])
        #expect(profiles[0].autoSubmit == false)
        #expect(!profiles[1].enabled)
        #expect(profiles[1].postProcessEnabled == nil)

        // `saveProfile(_:)` encodes `AppProfile` directly; verify keys match Rust.
        let encoded = try HandyJSON.encoder.encode(profiles[0])
        let object = try JSONSerialization.jsonObject(with: encoded) as? [String: Any]
        #expect(object?["id"] as? String == "profile_1")
        #expect(object?["name"] as? String == "Mail")
        #expect(object?["enabled"] as? Bool == true)
        #expect(object?["app_bundle_ids"] as? [String] == ["com.apple.mail"])
        #expect(object?["app_name_patterns"] as? [String] == ["Mail"])
        #expect(object?["post_process_enabled"] as? Bool == true)
        #expect(object?["post_process_prompt_id"] as? String == "prompt_email")
    }

    @Test func profileCreateRequestEncodesKeys() throws {
        let request = ProfileCreateRequest(
            id: "profile_new",
            name: "Editor",
            enabled: true,
            appBundleIds: ["com.example.editor"],
            appNamePatterns: ["Editor"],
            postProcessEnabled: false,
            postProcessPromptId: "prompt_email"
        )
        let data = try HandyJSON.encoder.encode(request)
        let object = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        #expect(object?["id"] as? String == "profile_new")
        #expect(object?["name"] as? String == "Editor")
        #expect(object?["app_bundle_ids"] as? [String] == ["com.example.editor"])
        #expect(object?["app_name_patterns"] as? [String] == ["Editor"])
        #expect(object?["post_process_enabled"] as? Bool == false)
        #expect(object?["post_process_prompt_id"] as? String == "prompt_email")
    }

    // MARK: - Dictionary & logs

    @Test func decodesDictionaryAndLogTailPayloads() throws {
        let dictionary = try decoder.decode(
            [String].self,
            from: Data(#"["Handy","Kubernetes","Gleb"]"#.utf8)
        )
        #expect(dictionary == ["Handy", "Kubernetes", "Gleb"])

        let tail = try decoder.decode(
            LogTailResponse.self,
            from: Data(#"{"lines":["2026-12-21 INFO ready","2026-12-21 WARN retry"]}"#.utf8)
        )
        #expect(tail.lines.count == 2)
        #expect(tail.lines[0].contains("INFO"))
        #expect(tail.lines[1].contains("WARN"))
    }

    // MARK: - Notices, folders, status

    @Test func decodesActiveNoticesAndDebugPayloads() throws {
        let status = try decoder.decode(
            StatusSnapshot.self,
            from: Data(
                #"{"version":"0.9.1","is_recording":false,"active_notices":[{"code":"PasteFailed","level":"error","source":"dictation","detail":"Accessibility required"}]}"#.utf8
            )
        )
        #expect(status.version == "0.9.1")
        #expect(status.activeNotices.count == 1)
        #expect(status.activeNotices[0].code == "PasteFailed")
        #expect(status.activeNotices[0].level == "error")
        #expect(status.activeNotices[0].source == "dictation")
        #expect(status.activeNotices[0].detail == "Accessibility required")
        #expect(status.activeNotices[0].id == "dictation:PasteFailed")

        let dismissed = try decoder.decode(
            NoticeDismissResponse.self,
            from: Data(#"{"ok":true,"cleared":1}"#.utf8)
        )
        #expect(dismissed.ok)
        #expect(dismissed.cleared == 1)

        let folder = try decoder.decode(
            OpenFolderResponse.self,
            from: Data(#"{"ok":true,"kind":"recordings"}"#.utf8)
        )
        #expect(folder.ok)
        #expect(folder.kind == "recordings")

        let requestData = try HandyJSON.encoder.encode(OpenFolderRequest(kind: OpenFolderKind.appData.rawValue))
        let requestObject = try JSONSerialization.jsonObject(with: requestData) as? [String: String]
        #expect(requestObject?["kind"] == "app_data")
    }

    // MARK: - Settings

    @Test func decodesPhaseN3SettingsAndDefaults() throws {
        let json = """
        {
          "post_process_enabled": true,
          "post_process_provider_id": "custom",
          "post_process_providers": [
            {
              "id": "custom",
              "label": "Custom",
              "base_url": "http://localhost:11434/v1",
              "allow_base_url_edit": true,
              "models_endpoint": "/models",
              "supports_structured_output": false,
              "api_format": "openai",
              "is_editor_provider": false
            }
          ],
          "post_process_api_keys": {"custom": "[REDACTED]"},
          "post_process_models": {"custom": "qwen2.5"},
          "post_process_selected_prompt_id": "prompt_1",
          "native_editor_enabled": true,
          "native_editor_compat_port": 61966,
          "vad_enabled": true,
          "vad_backend": "earshot",
          "long_form_chunking": false,
          "lazy_stream_close": true,
          "airpods_mode": true,
          "filler_word_removal_enabled": false,
          "append_trailing_space": true,
          "clipboard_handling": "copy_to_clipboard",
          "paste_method": "direct",
          "history_limit": 25,
          "recording_retention_period": "weeks2",
          "privacy_mode_ram_only": true,
          "redact_secrets_before_llm": false,
          "control_api_enabled": false,
          "control_api_port": 18424,
          "hud_renderer": "native_hud",
          "lazy_main_window": true,
          "app_profiles_enabled": false
        }
        """
        let settings = try decoder.decode(PhaseN3Settings.self, from: Data(json.utf8))
        #expect(settings.postProcessEnabled)
        #expect(settings.postProcessProviderId == "custom")
        #expect(settings.postProcessProviders.count == 1)
        let provider = try #require(settings.postProcessProviders.first)
        #expect(provider.id == "custom")
        #expect(provider.label == "Custom")
        #expect(provider.baseUrl == "http://localhost:11434/v1")
        #expect(provider.allowBaseUrlEdit)
        #expect(provider.modelsEndpoint == "/models")
        #expect(provider.apiFormat == "openai")
        #expect(settings.postProcessApiKeys["custom"] == "[REDACTED]")
        #expect(settings.postProcessModels["custom"] == "qwen2.5")
        #expect(settings.postProcessSelectedPromptId == "prompt_1")
        #expect(settings.nativeEditorEnabled)
        #expect(settings.nativeEditorCompatPort == 61966)
        #expect(settings.vadEnabled)
        #expect(settings.vadBackend == "earshot")
        #expect(!settings.longFormChunking)
        #expect(settings.lazyStreamClose)
        #expect(settings.airpodsMode)
        #expect(!settings.fillerWordRemovalEnabled)
        #expect(settings.appendTrailingSpace)
        #expect(settings.clipboardHandling == "copy_to_clipboard")
        #expect(settings.pasteMethod == "direct")
        #expect(settings.historyLimit == 25)
        #expect(settings.recordingRetentionPeriod == "weeks2")
        #expect(settings.privacyModeRamOnly)
        #expect(!settings.redactSecretsBeforeLlm)
        #expect(!settings.controlApiEnabled)
        #expect(settings.controlApiPort == 18424)
        #expect(settings.hudRenderer == "native_hud")
        #expect(settings.lazyMainWindow)
        #expect(!settings.appProfilesEnabled)

        let defaults = try decoder.decode(PhaseN3Settings.self, from: Data("{}".utf8))
        #expect(!defaults.postProcessEnabled)
        #expect(defaults.postProcessProviderId == "openai")
        #expect(defaults.nativeEditorCompatPort == 61966)
        #expect(defaults.vadEnabled)
        #expect(defaults.vadBackend == "silero")
        #expect(defaults.longFormChunking)
        #expect(!defaults.lazyStreamClose)
        #expect(defaults.fillerWordRemovalEnabled)
        #expect(defaults.clipboardHandling == "dont_modify")
        #expect(defaults.pasteMethod == "ctrl_v")
        #expect(defaults.historyLimit == 5)
        #expect(defaults.recordingRetentionPeriod == "preserve_limit")
        #expect(defaults.redactSecretsBeforeLlm)
        #expect(defaults.controlApiEnabled)
        #expect(defaults.controlApiPort == 18423)
        #expect(defaults.hudRenderer == "webview")
        #expect(!defaults.lazyMainWindow)
        #expect(defaults.appProfilesEnabled)
    }

    @Test func encodesNestedSettingsPatch() throws {
        let patch = PhaseN3SettingsPatch([
            "post_process_models": .object(["custom": .string("llama3")]),
            "post_process_providers": .array([
                .object([
                    "id": .string("custom"),
                    "base_url": .string("http://localhost:11434/v1"),
                    "allow_base_url_edit": .bool(true),
                ]),
            ]),
            "native_editor_compat_port": .int(62000),
        ])
        let data = try HandyJSON.encoder.encode(patch)
        let object = try JSONSerialization.jsonObject(with: data) as? [String: Any]
        #expect((object?["post_process_models"] as? [String: String])?["custom"] == "llama3")
        #expect(object?["native_editor_compat_port"] as? Int == 62000)
        let providers = object?["post_process_providers"] as? [[String: Any]]
        #expect(providers?.count == 1)
        #expect(providers?.first?["id"] as? String == "custom")
        #expect(providers?.first?["allow_base_url_edit"] as? Bool == true)
    }
}
