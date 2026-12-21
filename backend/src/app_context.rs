use crate::settings::{AppProfile, AppSettings};
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActiveAppContext {
    pub bundle_id: Option<String>,
    pub app_name: Option<String>,
    pid: Option<i32>,
    pub(crate) window_title: Option<String>,
}

impl ActiveAppContext {
    pub fn verifies_edit_target(&self, current: &Self) -> bool {
        self == current
            && self.bundle_id.as_ref().is_some_and(|id| !id.is_empty())
            && self.app_name.as_ref().is_some_and(|name| !name.is_empty())
            && self.pid.is_some()
            && self
                .window_title
                .as_ref()
                .is_some_and(|title| !title.is_empty())
    }
}

pub fn active_app_context() -> ActiveAppContext {
    active_app_context_fast()
}

pub fn active_app_context_fast() -> ActiveAppContext {
    if let Some(app) = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication() {
        return ActiveAppContext {
            bundle_id: app.bundleIdentifier().map(|id| id.to_string()),
            app_name: app.localizedName().map(|name| name.to_string()),
            pid: Some(app.processIdentifier()),
            window_title: None,
        };
    }
    ActiveAppContext::default()
}

pub fn active_edit_context() -> ActiveAppContext {
    active_app_context_fast().with_window_title()
}

impl ActiveAppContext {
    pub(crate) fn document_path(&self) -> Option<std::path::PathBuf> {
        let document = macos::focused_window_string(self.pid?, "AXDocument")?;
        let url = reqwest::Url::parse(&document).ok()?;
        url.to_file_path().ok()?.canonicalize().ok()
    }

    pub(crate) fn with_window_title(self) -> Self {
        let window_title = self
            .pid
            .and_then(|pid| macos::focused_window_string(pid, "AXTitle"));
        Self {
            window_title,
            ..self
        }
    }
}

mod macos {
    use objc2_foundation::NSString;
    use std::ffi::c_void;
    use std::ptr;

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
        fn AXUIElementGetTypeID() -> usize;
        fn AXUIElementSetMessagingTimeout(element: *const c_void, timeout: f32) -> i32;
        fn AXUIElementCopyAttributeValue(
            element: *const c_void,
            attribute: *const NSString,
            value: *mut *const c_void,
        ) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(value: *const c_void);
        fn CFGetTypeID(value: *const c_void) -> usize;
        fn CFStringGetTypeID() -> usize;
    }

    struct OwnedCf(*const c_void);

    impl Drop for OwnedCf {
        fn drop(&mut self) {
            // SAFETY: Each instance owns a non-null Create/Copy reference.
            unsafe { CFRelease(self.0) };
        }
    }

    impl OwnedCf {
        fn copy_attribute(&self, name: &str) -> Option<Self> {
            let attribute = NSString::from_str(name);
            let mut value = ptr::null();
            // SAFETY: The callers check that self is an AXUIElement. NSString
            // bridges to CFString and value is a writable out parameter.
            let error = unsafe { AXUIElementCopyAttributeValue(self.0, &*attribute, &mut value) };
            if error == 0 && !value.is_null() {
                Some(Self(value))
            } else {
                None
            }
        }
    }

    pub(super) fn focused_window_string(pid: i32, attribute: &str) -> Option<String> {
        // SAFETY: AX creates an application element for the supplied PID.
        let app = unsafe { AXUIElementCreateApplication(pid) };
        if app.is_null() {
            return None;
        }
        let app = OwnedCf(app);
        // SAFETY: app is an owned AXUIElement.
        unsafe { AXUIElementSetMessagingTimeout(app.0, 0.15) };
        let window = app.copy_attribute("AXFocusedWindow")?;
        // SAFETY: window owns a live CF value. Check its type before use.
        if unsafe { CFGetTypeID(window.0) != AXUIElementGetTypeID() } {
            return None;
        }
        // SAFETY: window was checked to be an AXUIElement.
        unsafe { AXUIElementSetMessagingTimeout(window.0, 0.15) };
        let value = window.copy_attribute(attribute)?;
        // SAFETY: value owns a live CF value. CFString bridges to NSString.
        if unsafe { CFGetTypeID(value.0) != CFStringGetTypeID() } {
            return None;
        }
        Some(unsafe { &*value.0.cast::<NSString>() }.to_string())
    }
}

pub fn resolve_profile<'a>(
    profiles: &'a [AppProfile],
    ctx: &ActiveAppContext,
) -> Option<&'a AppProfile> {
    let bundle = ctx.bundle_id.as_ref().map(|id| id.to_lowercase());
    let name = ctx.app_name.as_ref().map(|name| name.to_lowercase());
    let matches = |value: Option<&str>, patterns: &[String]| {
        value.is_some_and(|value| {
            patterns.iter().any(|pattern| {
                !pattern.trim().is_empty() && value.contains(&pattern.to_lowercase())
            })
        })
    };
    profiles
        .iter()
        .filter(|p| p.enabled)
        .find(|p| {
            bundle.as_deref().is_some_and(|bundle| {
                p.app_bundle_ids
                    .iter()
                    .any(|id| bundle == id.to_lowercase())
            })
        })
        .or_else(|| {
            profiles
                .iter()
                .filter(|p| p.enabled)
                .find(|p| matches(bundle.as_deref(), &p.app_bundle_ids))
        })
        .or_else(|| {
            profiles
                .iter()
                .filter(|p| p.enabled)
                .find(|p| matches(name.as_deref(), &p.app_name_patterns))
        })
}

pub fn apply_profile_to_settings(base: &AppSettings, profile: &AppProfile) -> AppSettings {
    let mut settings = base.clone();
    if let Some(language) = &profile.selected_language {
        settings.selected_language = language.clone();
    }
    if let Some(enabled) = profile.post_process_enabled {
        settings.post_process_enabled = enabled;
    }
    if let Some(id) = &profile.post_process_prompt_id {
        settings.post_process_selected_prompt_id = Some(id.clone());
    }
    if let Some(auto_submit) = profile.auto_submit {
        settings.auto_submit = auto_submit;
    }
    if let Some(id) = profile.selected_model.as_ref().filter(|id| !id.is_empty()) {
        settings.selected_model.clone_from(id);
        settings.stt_http_enabled = false;
    }
    if let Some(id) = profile
        .post_process_provider_id
        .as_ref()
        .filter(|id| !id.is_empty())
    {
        settings.post_process_provider_id.clone_from(id);
    }
    settings.profile_formatting_prompt = profile
        .formatting_prompt
        .clone()
        .filter(|prompt| !prompt.trim().is_empty())
        .or_else(|| {
            let id = profile.post_process_prompt_id.as_ref()?;
            base.post_process_prompts
                .iter()
                .find(|prompt| &prompt.id == id)
                .map(|prompt| prompt.prompt.clone())
        });
    settings.privacy_mode_ram_only |= profile.privacy_mode_ram_only == Some(true);
    settings.redact_secrets_before_llm |= profile.redact_secrets_before_llm == Some(true);
    settings.context_aware_post_processing &= profile.context_aware_post_processing != Some(false);
    settings.include_recent_history_context &=
        profile.include_recent_history_context != Some(false);
    if let Some(enabled) = profile.voice_commands_enabled {
        settings.voice_commands_enabled = enabled;
    }
    let mut seen = HashSet::new();
    settings
        .custom_words
        .extend(profile.custom_words.iter().cloned());
    settings
        .custom_words
        .retain(|word| seen.insert(word.to_lowercase()));
    settings
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn profile(value: Value) -> AppProfile {
        serde_json::from_value(value).unwrap()
    }

    pub(crate) fn edit_context() -> ActiveAppContext {
        ActiveAppContext {
            bundle_id: Some("com.example.editor".into()),
            app_name: Some("Editor".into()),
            pid: Some(123),
            window_title: Some("Draft".into()),
        }
    }

    #[test]
    fn edit_target_requires_a_verifiable_context_on_both_sides() {
        let empty = ActiveAppContext::default();
        assert!(!empty.verifies_edit_target(&empty));
        assert!(!empty.verifies_edit_target(&edit_context()));
        assert!(!edit_context().verifies_edit_target(&empty));
        let missing_window = ActiveAppContext {
            window_title: None,
            ..edit_context()
        };
        assert!(!missing_window.verifies_edit_target(&missing_window));
    }

    #[test]
    fn edit_target_rejects_app_process_or_window_mismatches() {
        let before = edit_context();
        assert!(before.verifies_edit_target(&edit_context()));
        for after in [
            ActiveAppContext {
                bundle_id: Some("com.example.other".into()),
                ..edit_context()
            },
            ActiveAppContext {
                app_name: Some("Other".into()),
                ..edit_context()
            },
            ActiveAppContext {
                pid: Some(321),
                ..edit_context()
            },
            ActiveAppContext {
                window_title: Some("Other draft".into()),
                ..edit_context()
            },
        ] {
            assert!(!before.verifies_edit_target(&after));
        }
    }

    #[test]
    fn enabled_exact_bundle_beats_substring_and_name_matches() {
        let mut profiles = [
            profile(json!({"id":"name","name":"Name","app_name_patterns":["CODE"]})),
            profile(json!({"id":"partial","name":"Partial","app_bundle_ids":["Microsoft"]})),
            profile(
                json!({"id":"disabled","name":"Disabled","app_bundle_ids":["com.microsoft.VSCode"],"enabled":false}),
            ),
            profile(json!({"id":"exact","name":"Exact","app_bundle_ids":["COM.MICROSOFT.VSCODE"]})),
        ];
        let mut ctx = ActiveAppContext {
            bundle_id: Some("com.microsoft.VSCode".into()),
            app_name: Some("Visual Studio Code".into()),
            ..ActiveAppContext::default()
        };
        assert_eq!(resolve_profile(&profiles, &ctx).unwrap().id, "exact");
        profiles[3].enabled = false;
        assert_eq!(resolve_profile(&profiles, &ctx).unwrap().id, "partial");
        ctx.bundle_id = None;
        assert_eq!(resolve_profile(&profiles, &ctx).unwrap().id, "name");
        assert!(resolve_profile(&profiles, &ActiveAppContext::default()).is_none());
        profiles[0].app_name_patterns = vec!["".into(), " ".into()];
        assert!(resolve_profile(&profiles, &ctx).is_none());
    }

    #[test]
    fn advanced_overrides_stay_local_to_the_session_and_can_only_tighten_privacy() {
        let base = AppSettings {
            selected_model: "global".into(),
            stt_http_enabled: true,
            stt_http_endpoint: "https://example.test/stt".into(),
            privacy_mode_ram_only: true,
            redact_secrets_before_llm: false,
            context_aware_post_processing: false,
            include_recent_history_context: true,
            ..AppSettings::default()
        };
        assert!(!base.voice_commands_enabled);

        let overrides = profile(json!({
            "id": "private-editor", "name": "Private editor", "selected_model": "on-device",
            "post_process_provider_id": "custom", "formatting_prompt": "Use concise paragraphs.",
            "privacy_mode_ram_only": false, "redact_secrets_before_llm": true,
            "context_aware_post_processing": true, "include_recent_history_context": false,
            "voice_commands_enabled": true
        }));
        let effective = apply_profile_to_settings(&base, &overrides);
        assert_eq!(effective.selected_model, "on-device");
        assert!(!effective.uses_http_stt());
        assert_eq!(effective.post_process_provider_id, "custom");
        assert_eq!(
            effective.profile_formatting_prompt.as_deref(),
            Some("Use concise paragraphs.")
        );
        assert!(effective.privacy_mode_ram_only);
        assert!(effective.redact_secrets_before_llm);
        assert!(!effective.context_aware_post_processing);
        assert!(!effective.include_recent_history_context);
        assert!(effective.voice_commands_enabled);
        assert!(serde_json::to_value(effective)
            .unwrap()
            .get("profile_formatting_prompt")
            .is_none());
        assert_eq!(base.selected_model, "global");
        assert!(base.uses_http_stt());
        assert!(!base.voice_commands_enabled);
    }

    #[test]
    fn overrides_only_configured_fields_and_preserves_dictionary_order() {
        let base = AppSettings {
            selected_language: "en".into(),
            post_process_enabled: true,
            auto_submit: false,
            post_process_selected_prompt_id: Some("global".into()),
            custom_words: vec!["Handy".into(), "Rust".into(), "Handy".into()],
            ..AppSettings::default()
        };
        let minimal = profile(json!({"id":"minimal","name":"Minimal"}));
        let defaults = apply_profile_to_settings(&base, &minimal);
        assert_eq!(defaults.selected_language, base.selected_language);
        assert_eq!(
            defaults.post_process_selected_prompt_id,
            base.post_process_selected_prompt_id
        );
        assert!(defaults.post_process_enabled);
        assert!(!defaults.auto_submit);

        let overrides = profile(json!({
            "id":"editor","name":"Editor","selected_language":"fr",
            "post_process_enabled":false,"post_process_prompt_id":"custom",
            "auto_submit":true,"custom_words":["rust","Swift","swift"]
        }));
        let effective = apply_profile_to_settings(&base, &overrides);
        assert_eq!(effective.custom_words, vec!["Handy", "Rust", "Swift"]);
        assert_eq!(effective.selected_language, "fr");
        assert_eq!(
            effective.post_process_selected_prompt_id.as_deref(),
            Some("custom")
        );
        assert!(!effective.post_process_enabled);
        assert!(effective.auto_submit);
        assert_eq!(base.custom_words, vec!["Handy", "Rust", "Handy"]);
    }
}
