use crate::settings::{AppProfile, AppSettings};
use std::collections::HashSet;

#[derive(Clone, Debug, Default)]
pub struct ActiveAppContext {
    pub bundle_id: Option<String>,
    pub app_name: Option<String>,
    pub pid: Option<i32>,
    pub(crate) window_title: Option<String>,
    pub url: Option<String>,
    pub domain: Option<String>,
    /// Optional bounded focused text included only when the user opted in.
    pub(crate) visible_text: Option<String>,
    /// Optional bounded plain-text clipboard content included only when opted in.
    pub(crate) clipboard: Option<String>,
}

impl PartialEq for ActiveAppContext {
    fn eq(&self, other: &Self) -> bool {
        self.bundle_id == other.bundle_id
            && self.app_name == other.app_name
            && self.pid == other.pid
            && self.window_title == other.window_title
            && self.url == other.url
            && self.domain == other.domain
    }
}

impl Eq for ActiveAppContext {}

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

/// Extract a normalized host/domain from a browser URL or bare host.
///
/// Lowercases the host, strips a leading `www.` and any trailing dot, and
/// ignores non-HTTP(S) or unparseable values.
pub fn extract_domain_from_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("about:")
        || lower.starts_with("data:")
        || lower.starts_with("javascript:")
        || lower.starts_with("file:")
        || lower.starts_with("chrome:")
        || lower.starts_with("safari:")
    {
        return None;
    }
    let candidate = if lower.contains("://") {
        trimmed.to_string()
    } else if lower.starts_with("mailto:") || lower.starts_with("tel:") {
        return None;
    } else {
        format!("https://{trimmed}")
    };
    let parsed = reqwest::Url::parse(&candidate).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    (!host.is_empty()).then_some(host)
}

pub fn active_app_context() -> ActiveAppContext {
    active_app_context_fast().with_browser_url()
}

pub fn active_app_context_fast() -> ActiveAppContext {
    if let Some(app) = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication() {
        return ActiveAppContext {
            bundle_id: app.bundleIdentifier().map(|id| id.to_string()),
            app_name: app.localizedName().map(|name| name.to_string()),
            pid: Some(app.processIdentifier()),
            ..ActiveAppContext::default()
        };
    }
    ActiveAppContext::default()
}

pub fn active_edit_context() -> ActiveAppContext {
    active_app_context_fast()
        .with_window_title()
        .with_browser_url()
}

/// Seed the native editor's frontmost-bundle cache with a fresh NSWorkspace
/// lookup right before post-processing or a hook. Only non-empty bundle ids are
/// seeded: a missing frontmost app must never poison the shared cache, and a
/// recording-start context may be stale by release time.
pub fn seed_native_editor_frontmost_bundle() {
    if let Some(bundle_id) = active_app_context_fast().bundle_id {
        if !bundle_id.is_empty() {
            crate::editor::hook_pipeline::set_frontmost_bundle_id_hint(&bundle_id);
        }
    }
}

fn looks_like_browser(ctx: &ActiveAppContext) -> bool {
    const BROWSER_BUNDLES: &[&str] = &[
        "com.apple.safari",
        "com.apple.safaritechnologypreview",
        "com.google.chrome",
        "com.google.chrome.canary",
        "com.google.chrome.beta",
        "com.google.chrome.dev",
        "org.chromium.chromium",
        "com.brave.browser",
        "com.microsoft.edgemac",
        "company.thebrowser.browser",
        "company.thebrowser.dia",
        "com.vivaldi.vivaldi",
        "com.kagi.orion",
        "com.kagi.kagimacos",
    ];
    if let Some(bundle) = ctx.bundle_id.as_deref() {
        if BROWSER_BUNDLES.contains(&bundle.to_ascii_lowercase().as_str()) {
            return true;
        }
    }
    let Some(name) = ctx.app_name.as_deref() else {
        return false;
    };
    let name = name.trim().to_ascii_lowercase();
    matches!(
        name.as_str(),
        "safari"
            | "safari technology preview"
            | "google chrome"
            | "google chrome canary"
            | "chrome"
            | "chromium"
            | "brave browser"
            | "brave"
            | "arc"
            | "dia"
            | "microsoft edge"
            | "vivaldi"
            | "orion"
    ) || name.starts_with("google chrome")
        || name.starts_with("safari technology")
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

    pub(crate) fn with_browser_url(mut self) -> Self {
        if looks_like_browser(&self) && !crate::secure_input::is_enabled_now() {
            if let Some(pid) = self.pid {
                if let Some(url) = macos::browser_url(pid) {
                    if let Some(domain) = extract_domain_from_url(&url) {
                        self.url = Some(url);
                        self.domain = Some(domain);
                    }
                }
            }
        }
        self
    }
}

/// Whether a text field has address/location-bar metadata rather than being
/// an arbitrary text field whose value merely looks URL-like.
fn is_address_bar_field(
    role: &str,
    subrole: Option<&str>,
    identifier: Option<&str>,
    description: Option<&str>,
    title: Option<&str>,
) -> bool {
    if subrole == Some("AXSecureTextField") || role == "AXSecureTextField" {
        return false;
    }
    if !matches!(role, "AXTextField" | "AXComboBox") {
        return false;
    }
    [identifier, description, title]
        .into_iter()
        .flatten()
        .any(|value| {
            let lower = value.to_ascii_lowercase();
            ["address", "location", "url", "omnibox", "browser_address"]
                .iter()
                .any(|needle| lower.contains(needle))
        })
}

mod macos {
    use objc2_foundation::NSString;
    use std::ffi::c_void;
    use std::ptr;
    use std::time::{Duration, Instant};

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
        fn CFArrayGetTypeID() -> usize;
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
        fn CFURLGetTypeID() -> usize;
        fn CFURLGetString(url: *const c_void) -> *const c_void;
    }

    const MAX_DEPTH: usize = 6;
    const MAX_NODES: usize = 160;
    const AX_TIMEOUT: f32 = 0.05;
    const TOTAL_BUDGET: Duration = Duration::from_millis(250);

    struct OwnedCf(*const c_void);

    impl Drop for OwnedCf {
        fn drop(&mut self) {
            // SAFETY: Each instance owns a non-null Create/Copy reference.
            unsafe { CFRelease(self.0) };
        }
    }

    impl OwnedCf {
        fn copy_attribute(&self, name: &str) -> Option<Self> {
            copy_ax_attribute(self.0, name)
        }

        fn read_string(&self) -> Option<String> {
            // SAFETY: self owns a live CF object. Check its type before bridging.
            unsafe {
                if CFGetTypeID(self.0) != CFStringGetTypeID() {
                    return None;
                }
                Some((&*self.0.cast::<NSString>()).to_string())
            }
        }

        fn read_url(&self) -> Option<String> {
            // SAFETY: self owns a live CF object. Check its URL/string type first.
            unsafe {
                if CFGetTypeID(self.0) == CFURLGetTypeID() {
                    let string = CFURLGetString(self.0);
                    if string.is_null() || CFGetTypeID(string) != CFStringGetTypeID() {
                        return None;
                    }
                    return Some((&*string.cast::<NSString>()).to_string());
                }
                if CFGetTypeID(self.0) == CFStringGetTypeID() {
                    return Some((&*self.0.cast::<NSString>()).to_string());
                }
                None
            }
        }
    }

    fn copy_ax_attribute(element: *const c_void, name: &str) -> Option<OwnedCf> {
        let attribute = NSString::from_str(name);
        let mut value = ptr::null();
        // SAFETY: element is an AXUIElement, NSString bridges to CFString and
        // value is a writable out parameter.
        let error = unsafe { AXUIElementCopyAttributeValue(element, &*attribute, &mut value) };
        if error == 0 && !value.is_null() {
            Some(OwnedCf(value))
        } else {
            None
        }
    }

    fn is_ax_element(value: &OwnedCf) -> bool {
        // SAFETY: value owns a live CoreFoundation object.
        unsafe { CFGetTypeID(value.0) == AXUIElementGetTypeID() }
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
        if !is_ax_element(&window) {
            return None;
        }
        // SAFETY: window was checked to be an AXUIElement.
        unsafe { AXUIElementSetMessagingTimeout(window.0, 0.15) };
        window.copy_attribute(attribute)?.read_string()
    }

    pub(super) fn browser_url(pid: i32) -> Option<String> {
        if crate::secure_input::is_enabled_now() {
            return None;
        }
        // SAFETY: AX creates an application element for the supplied PID.
        let app = unsafe { AXUIElementCreateApplication(pid) };
        if app.is_null() {
            return None;
        }
        let app = OwnedCf(app);
        // SAFETY: app is an owned AXUIElement.
        unsafe { AXUIElementSetMessagingTimeout(app.0, 0.15) };
        let window = app.copy_attribute("AXFocusedWindow")?;
        if !is_ax_element(&window) {
            return None;
        }
        let deadline = Instant::now() + TOTAL_BUDGET;
        let mut nodes = 0;
        let web_area = search_web_area_url(window.0, 0, &mut nodes, deadline);
        if web_area.is_some() {
            return web_area;
        }
        nodes = 0;
        search_address_bar_url(window.0, 0, &mut nodes, deadline)
    }

    fn text_field_url(element: *const c_void) -> Option<String> {
        let value = copy_ax_attribute(element, "AXValue")?.read_string()?;
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || (trimmed.contains('.') && !lower.contains(':'))
        {
            Some(trimmed.to_string())
        } else {
            None
        }
    }

    fn element_string(element: *const c_void, attribute: &str) -> Option<String> {
        copy_ax_attribute(element, attribute).and_then(|value| value.read_string())
    }

    fn address_bar_url(element: *const c_void) -> Option<String> {
        let role = element_string(element, "AXRole")?;
        if !matches!(role.as_str(), "AXTextField" | "AXComboBox") {
            return None;
        }
        let subrole = element_string(element, "AXSubrole");
        let identifier = element_string(element, "AXIdentifier");
        let description = element_string(element, "AXDescription");
        let title = element_string(element, "AXTitle");
        if !super::is_address_bar_field(
            &role,
            subrole.as_deref(),
            identifier.as_deref(),
            description.as_deref(),
            title.as_deref(),
        ) {
            return None;
        }
        text_field_url(element)
    }

    fn children_of(element: *const c_void) -> Option<OwnedCf> {
        let children = copy_ax_attribute(element, "AXChildren")?;
        // SAFETY: value owns a live CoreFoundation object.
        (unsafe { CFGetTypeID(children.0) } == unsafe { CFArrayGetTypeID() }).then_some(children)
    }

    fn search_children(
        element: *const c_void,
        depth: usize,
        nodes: &mut usize,
        deadline: Instant,
        mut visit: impl FnMut(*const c_void, usize, &mut usize, Instant) -> Option<String>,
    ) -> Option<String> {
        if Instant::now() >= deadline || depth >= MAX_DEPTH || *nodes >= MAX_NODES {
            return None;
        }
        if unsafe { CFGetTypeID(element) } != unsafe { AXUIElementGetTypeID() } {
            return None;
        }
        let children = children_of(element)?;
        // SAFETY: children was checked to be a CFArray.
        let count = unsafe { CFArrayGetCount(children.0) };
        let limit = count.clamp(0, 64);
        for index in 0..limit {
            if Instant::now() >= deadline || *nodes >= MAX_NODES {
                break;
            }
            // SAFETY: index is within the array bounds; the returned element is
            // borrowed from the array, which stays alive during recursion.
            let child = unsafe { CFArrayGetValueAtIndex(children.0, index) };
            if child.is_null() {
                continue;
            }
            if let Some(url) = visit(child, depth + 1, nodes, deadline) {
                return Some(url);
            }
        }
        None
    }

    fn search_web_area_url(
        element: *const c_void,
        depth: usize,
        nodes: &mut usize,
        deadline: Instant,
    ) -> Option<String> {
        if Instant::now() >= deadline || depth > MAX_DEPTH || *nodes >= MAX_NODES {
            return None;
        }
        if unsafe { CFGetTypeID(element) } != unsafe { AXUIElementGetTypeID() } {
            return None;
        }
        *nodes += 1;
        // SAFETY: element was checked to be an AXUIElement.
        unsafe { AXUIElementSetMessagingTimeout(element, AX_TIMEOUT) };
        let role = element_string(element, "AXRole").unwrap_or_default();
        if role == "AXWebArea" {
            return copy_ax_attribute(element, "AXURL")
                .and_then(|value| value.read_url())
                .filter(|url| super::extract_domain_from_url(url).is_some());
        }
        search_children(element, depth, nodes, deadline, search_web_area_url)
    }

    fn search_address_bar_url(
        element: *const c_void,
        depth: usize,
        nodes: &mut usize,
        deadline: Instant,
    ) -> Option<String> {
        if Instant::now() >= deadline || depth > MAX_DEPTH || *nodes >= MAX_NODES {
            return None;
        }
        if unsafe { CFGetTypeID(element) } != unsafe { AXUIElementGetTypeID() } {
            return None;
        }
        *nodes += 1;
        // SAFETY: element was checked to be an AXUIElement.
        unsafe { AXUIElementSetMessagingTimeout(element, AX_TIMEOUT) };
        if let Some(url) =
            address_bar_url(element).filter(|url| super::extract_domain_from_url(url).is_some())
        {
            return Some(url);
        }
        search_children(element, depth, nodes, deadline, search_address_bar_url)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum DomainMatchRank {
    Suffix = 1,
    Exact = 2,
}

fn normalize_domain_pattern(pattern: &str) -> Option<(String, bool)> {
    let mut value = pattern.trim().to_ascii_lowercase();
    if value.is_empty() {
        return None;
    }
    for prefix in ["https://", "http://"] {
        if let Some(rest) = value.strip_prefix(prefix) {
            value = rest.to_string();
            break;
        }
    }
    if let Some((host, _)) = value.split_once('/') {
        value = host.to_string();
    }
    let value = value.trim_end_matches('.').to_string();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix("*.") {
        let rest = rest.trim_start_matches('.');
        let rest = rest.strip_prefix("www.").unwrap_or(rest);
        return (!rest.is_empty()).then(|| (rest.to_string(), true));
    }
    if let Some(rest) = value.strip_prefix('.') {
        let rest = rest.strip_prefix("www.").unwrap_or(rest);
        return (!rest.is_empty()).then(|| (rest.to_string(), true));
    }
    let value = value.strip_prefix("www.").unwrap_or(&value);
    (!value.is_empty()).then(|| (value.to_string(), false))
}

fn domain_pattern_rank(pattern: &str, domain: &str) -> Option<DomainMatchRank> {
    let (base, wildcard) = normalize_domain_pattern(pattern)?;
    if domain == base {
        return (!wildcard).then_some(DomainMatchRank::Exact);
    }
    domain
        .ends_with(&format!(".{base}"))
        .then_some(DomainMatchRank::Suffix)
}

fn pattern_list_matches(value: Option<&str>, patterns: &[String]) -> bool {
    let Some(value) = value else {
        return false;
    };
    patterns.iter().any(|pattern| {
        let pattern = pattern.trim().to_lowercase();
        !pattern.is_empty() && value.contains(&pattern)
    })
}

fn bundle_list_matches(bundle: Option<&str>, patterns: &[String]) -> bool {
    pattern_list_matches(bundle, patterns)
}

fn profile_domain_rank(profile: &AppProfile, ctx: &ActiveAppContext) -> Option<DomainMatchRank> {
    if profile.domain_patterns.iter().all(|p| p.trim().is_empty()) {
        return None;
    }
    let domain = ctx.domain.as_deref()?.to_ascii_lowercase();
    let bundle = ctx.bundle_id.as_ref().map(|id| id.to_lowercase());
    let name = ctx.app_name.as_ref().map(|name| name.to_lowercase());
    if !profile.app_bundle_ids.is_empty()
        && !bundle_list_matches(bundle.as_deref(), &profile.app_bundle_ids)
    {
        return None;
    }
    if !profile.app_name_patterns.is_empty()
        && !pattern_list_matches(name.as_deref(), &profile.app_name_patterns)
    {
        return None;
    }
    profile
        .domain_patterns
        .iter()
        .filter_map(|pattern| domain_pattern_rank(pattern, &domain))
        .max()
}

pub fn resolve_profile<'a>(
    profiles: &'a [AppProfile],
    ctx: &ActiveAppContext,
) -> Option<&'a AppProfile> {
    let mut best_domain: Option<(DomainMatchRank, &'a AppProfile)> = None;
    for profile in profiles.iter().filter(|p| p.enabled) {
        let Some(rank) = profile_domain_rank(profile, ctx) else {
            continue;
        };
        if best_domain.is_none_or(|(best_rank, _)| rank > best_rank) {
            best_domain = Some((rank, profile));
        }
    }
    if let Some((_, profile)) = best_domain {
        return Some(profile);
    }

    let bundle = ctx.bundle_id.as_ref().map(|id| id.to_lowercase());
    let name = ctx.app_name.as_ref().map(|name| name.to_lowercase());
    let generic = || {
        profiles
            .iter()
            .filter(|p| p.enabled && p.domain_patterns.iter().all(|d| d.trim().is_empty()))
    };
    generic()
        .find(|p| {
            bundle.as_deref().is_some_and(|bundle| {
                p.app_bundle_ids
                    .iter()
                    .any(|id| bundle == id.trim().to_lowercase())
            })
        })
        .or_else(|| generic().find(|p| pattern_list_matches(bundle.as_deref(), &p.app_bundle_ids)))
        .or_else(|| generic().find(|p| pattern_list_matches(name.as_deref(), &p.app_name_patterns)))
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
    settings.include_screen_context &= profile.include_screen_context != Some(false);
    settings.include_clipboard_context &= profile.include_clipboard_context != Some(false);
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
            ..ActiveAppContext::default()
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
    fn extracts_normalized_domains_from_browser_urls() {
        assert_eq!(
            extract_domain_from_url("https://www.GitHub.com:443/org/repo?x=1#y").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            extract_domain_from_url("http://mail.google.com/inbox").as_deref(),
            Some("mail.google.com")
        );
        assert_eq!(
            extract_domain_from_url("https://example.com.").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            extract_domain_from_url("HTTPS://Sub.Example.CO.UK/path").as_deref(),
            Some("sub.example.co.uk")
        );
        assert_eq!(
            extract_domain_from_url("github.com/path").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            extract_domain_from_url("www.github.com").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            extract_domain_from_url("https://user:pass@www.example.com/path").as_deref(),
            Some("example.com")
        );
        assert_eq!(
            extract_domain_from_url("https://localhost:3000").as_deref(),
            Some("localhost")
        );
    }

    #[test]
    fn rejects_non_http_and_invalid_urls() {
        for value in [
            "",
            "   ",
            "about:blank",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com/file",
            "mailto:user@example.com",
            "not a url",
            "https://",
            "http://[::1",
        ] {
            assert_eq!(extract_domain_from_url(value), None, "url={value:?}");
        }
    }

    #[test]
    fn domain_profile_beats_generic_browser_bundle_profile() {
        let profiles = [
            profile(json!({
                "id": "chrome-generic", "name": "Chrome",
                "app_bundle_ids": ["com.google.Chrome"], "formatting_prompt": "generic"
            })),
            profile(json!({
                "id": "github", "name": "GitHub",
                "domain_patterns": ["github.com"], "app_bundle_ids": ["com.google.Chrome"],
                "formatting_prompt": "github"
            })),
            profile(json!({
                "id": "gmail", "name": "Gmail",
                "domain_patterns": ["mail.google.com"], "formatting_prompt": "gmail"
            })),
            profile(json!({
                "id": "wildcard", "name": "Wild",
                "domain_patterns": ["*.example.com"], "formatting_prompt": "wild"
            })),
        ];
        let ctx = ActiveAppContext {
            bundle_id: Some("com.google.Chrome".into()),
            app_name: Some("Google Chrome".into()),
            domain: Some("api.github.com".into()),
            url: Some("https://api.github.com/repos".into()),
            ..ActiveAppContext::default()
        };
        assert_eq!(resolve_profile(&profiles, &ctx).unwrap().id, "github");

        let ctx = ActiveAppContext {
            domain: Some("mail.google.com".into()),
            ..ctx
        };
        assert_eq!(resolve_profile(&profiles, &ctx).unwrap().id, "gmail");

        let ctx = ActiveAppContext {
            domain: Some("docs.example.com".into()),
            ..ctx
        };
        assert_eq!(resolve_profile(&profiles, &ctx).unwrap().id, "wildcard");

        let ctx = ActiveAppContext {
            domain: Some("example.com".into()),
            ..ctx
        };
        assert_eq!(
            resolve_profile(&profiles, &ctx).unwrap().id,
            "chrome-generic"
        );
    }

    #[test]
    fn domain_profile_with_bundle_requires_both_and_exact_domain_wins() {
        let profiles = [
            profile(json!({
                "id": "generic-suffix", "name": "Suffix",
                "domain_patterns": ["github.com"]
            })),
            profile(json!({
                "id": "exact", "name": "Exact",
                "domain_patterns": ["api.github.com"]
            })),
            profile(json!({
                "id": "chrome-only", "name": "Chrome",
                "domain_patterns": ["github.com"], "app_bundle_ids": ["com.google.Chrome"]
            })),
        ];
        let ctx = ActiveAppContext {
            bundle_id: Some("com.apple.Safari".into()),
            app_name: Some("Safari".into()),
            domain: Some("api.github.com".into()),
            ..ActiveAppContext::default()
        };
        assert_eq!(resolve_profile(&profiles, &ctx).unwrap().id, "exact");
        let ctx = ActiveAppContext {
            bundle_id: Some("com.google.Chrome".into()),
            app_name: Some("Google Chrome".into()),
            domain: Some("api.github.com".into()),
            ..ActiveAppContext::default()
        };
        assert_eq!(resolve_profile(&profiles, &ctx).unwrap().id, "exact");
        // A domain profile with bundle IDs must not fall back to generic bundle
        // matching when its domain does not match.
        let only_bundle = [profile(json!({
            "id": "chrome-github", "name": "Chrome GitHub",
            "domain_patterns": ["github.com"], "app_bundle_ids": ["com.google.Chrome"]
        }))];
        let ctx = ActiveAppContext {
            bundle_id: Some("com.google.Chrome".into()),
            app_name: Some("Google Chrome".into()),
            domain: Some("example.com".into()),
            ..ActiveAppContext::default()
        };
        assert!(resolve_profile(&only_bundle, &ctx).is_none());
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
            include_screen_context: true,
            include_clipboard_context: true,
            ..AppSettings::default()
        };
        assert!(!base.voice_commands_enabled);

        let overrides = profile(json!({
            "id": "private-editor", "name": "Private editor", "selected_model": "on-device",
            "post_process_provider_id": "custom", "formatting_prompt": "Use concise paragraphs.",
            "privacy_mode_ram_only": false, "redact_secrets_before_llm": true,
            "context_aware_post_processing": true, "include_recent_history_context": false,
            "include_screen_context": false, "include_clipboard_context": false,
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
        assert!(!effective.include_screen_context);
        assert!(!effective.include_clipboard_context);
        assert!(effective.voice_commands_enabled);
        assert!(serde_json::to_value(&effective)
            .unwrap()
            .get("profile_formatting_prompt")
            .is_none());
        assert_eq!(base.selected_model, "global");
        assert!(base.uses_http_stt());
        assert!(!base.voice_commands_enabled);

        let cannot_enable = profile(json!({
            "id": "opt-in", "name": "Opt in",
            "include_screen_context": true, "include_clipboard_context": true
        }));
        let off = AppSettings::default();
        let effective = apply_profile_to_settings(&off, &cannot_enable);
        assert!(!effective.include_screen_context);
        assert!(!effective.include_clipboard_context);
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

#[cfg(test)]
mod address_bar_tests {
    use super::is_address_bar_field;

    #[test]
    fn rejects_arbitrary_and_secure_text_fields() {
        assert!(!is_address_bar_field(
            "AXTextField",
            None,
            Some("note_editor"),
            Some("Notes"),
            Some("Draft"),
        ));
        assert!(!is_address_bar_field(
            "AXTextField",
            Some("AXSearchField"),
            None,
            None,
            None,
        ));
        assert!(!is_address_bar_field(
            "AXComboBox",
            None,
            Some("search_filter"),
            None,
            None,
        ));
        assert!(!is_address_bar_field(
            "AXTextField",
            Some("AXSecureTextField"),
            Some("address_bar"),
            Some("Address"),
            Some("URL"),
        ));
        assert!(!is_address_bar_field(
            "AXStaticText",
            Some("AXSearchField"),
            Some("address_bar"),
            None,
            None,
        ));
    }

    #[test]
    fn accepts_address_bar_metadata_and_comboboxes() {
        assert!(is_address_bar_field(
            "AXTextField",
            Some("AXSearchField"),
            None,
            Some("Address and search bar"),
            None,
        ));
        assert!(is_address_bar_field(
            "AXTextField",
            None,
            Some("WEB_BROWSER_ADDRESS_AND_SEARCH_FIELD"),
            None,
            None,
        ));
        assert!(is_address_bar_field(
            "AXTextField",
            None,
            None,
            Some("Address and search bar"),
            None,
        ));
        assert!(is_address_bar_field(
            "AXComboBox",
            None,
            Some("omnibox"),
            None,
            None,
        ));
        assert!(is_address_bar_field(
            "AXTextField",
            None,
            None,
            None,
            Some("Location"),
        ));
    }
}
