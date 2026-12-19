use crate::settings::{AppProfile, AppSettings};
use std::collections::HashSet;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ActiveAppContext {
    pub bundle_id: Option<String>,
    pub app_name: Option<String>,
}

pub fn active_app_context() -> ActiveAppContext {
    #[cfg(target_os = "macos")]
    if let Some(app) = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication() {
        return ActiveAppContext {
            bundle_id: app.bundleIdentifier().map(|id| id.to_string()),
            app_name: app.localizedName().map(|name| name.to_string()),
        };
    }
    ActiveAppContext::default()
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
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn profile(value: Value) -> AppProfile {
        serde_json::from_value(value).unwrap()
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
            "auto_submit":true,"custom_words":["rust","Tauri","tauri"]
        }));
        let effective = apply_profile_to_settings(&base, &overrides);
        assert_eq!(effective.custom_words, vec!["Handy", "Rust", "Tauri"]);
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
