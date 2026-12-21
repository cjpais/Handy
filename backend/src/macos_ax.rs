#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) enum AxReplaceOutcome {
    Replaced,
    SelectionChanged,
    Unsupported,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FocusedElementIdentity {
    pid: i32,
    role: String,
    subrole: Option<String>,
    identifier: Option<String>,
    description: Option<String>,
}

#[cfg(any(target_os = "macos", test))]
fn verify_trailing_utf16_range(
    value: &str,
    caret_utf16: usize,
    expected: &str,
) -> Option<(usize, usize)> {
    let length = expected.encode_utf16().count();
    let start = caret_utf16.checked_sub(length)?;
    let actual = &value[utf16_byte_offset(value, start)?..utf16_byte_offset(value, caret_utf16)?];
    (actual == expected).then_some((start, length))
}

#[cfg(any(target_os = "macos", test))]
fn utf16_byte_offset(value: &str, offset: usize) -> Option<usize> {
    let mut units = 0;
    for (index, ch) in value.char_indices() {
        if units >= offset {
            return (units == offset).then_some(index);
        }
        units += ch.len_utf16();
    }
    (units == offset).then_some(value.len())
}

#[cfg(target_os = "macos")]
pub(crate) use platform::{
    focused_element_identity, read_selected_text, replace_selected_text,
    replace_trailing_text_at_caret, CommandTarget,
};

#[cfg(not(target_os = "macos"))]
pub(crate) fn read_selected_text() -> Option<String> {
    None
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn replace_selected_text(_: &str, _: &str) -> Result<AxReplaceOutcome, String> {
    Ok(AxReplaceOutcome::Unsupported)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn focused_element_identity() -> Option<FocusedElementIdentity> {
    None
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn replace_trailing_text_at_caret(
    _: &FocusedElementIdentity,
    _: &str,
    _: &str,
    _: impl Fn() -> bool,
) -> Result<bool, String> {
    Ok(false)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{
        utf16_byte_offset, verify_trailing_utf16_range, AxReplaceOutcome, FocusedElementIdentity,
    };
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSString;
    use std::{ffi::c_void, ptr, ptr::NonNull, sync::Arc};

    type CfRef = *const c_void;
    const UTF8: u32 = 0x0800_0100;
    const AX_VALUE_CF_RANGE: u32 = 4;
    const AX_ERROR_CANNOT_COMPLETE: i32 = -25204;
    const AX_ERROR_ATTRIBUTE_UNSUPPORTED: i32 = -25205;
    const AX_ERROR_NOT_IMPLEMENTED: i32 = -25208;
    const AX_ERROR_NO_VALUE: i32 = -25212;
    const SECURE_TEXT_FIELD: &str = "AXSecureTextField";
    const SELECTED_TEXT: &str = "AXSelectedText";
    const SELECTED_RANGE: &str = "AXSelectedTextRange";
    const VALUE: &str = "AXValue";

    #[repr(C)]
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    struct CfRange {
        location: isize,
        length: isize,
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXUIElementCreateSystemWide() -> CfRef;
        fn AXUIElementGetPid(element: CfRef, pid: *mut i32) -> i32;
        fn AXUIElementGetTypeID() -> usize;
        fn AXUIElementSetMessagingTimeout(element: CfRef, timeout: f32) -> i32;
        fn AXUIElementCopyAttributeValue(
            element: CfRef,
            name: *const NSString,
            out: *mut CfRef,
        ) -> i32;
        fn AXUIElementIsAttributeSettable(element: CfRef, name: CfRef, out: *mut u8) -> i32;
        fn AXUIElementSetAttributeValue(element: CfRef, name: CfRef, value: CfRef) -> i32;
        fn AXValueGetTypeID() -> usize;
        fn AXValueGetValue(value: CfRef, kind: u32, out: *mut c_void) -> u8;
        fn AXValueCreate(kind: u32, value: *const c_void) -> CfRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(value: CfRef);
        fn CFEqual(left: CfRef, right: CfRef) -> u8;
        fn CFGetTypeID(value: CfRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFStringCreateWithBytes(
            allocator: CfRef,
            bytes: *const u8,
            length: isize,
            encoding: u32,
            external: u8,
        ) -> CfRef;
        fn CFStringGetLength(value: CfRef) -> isize;
        fn CFStringGetCharacters(value: CfRef, range: CfRange, buffer: *mut u16);
    }

    // Holds exactly one non-null reference returned by a CF Create or Copy call.
    struct OwnedCf(NonNull<c_void>);

    impl OwnedCf {
        fn from_create_or_copy(value: CfRef) -> Option<Self> {
            NonNull::new(value.cast_mut()).map(Self)
        }

        fn as_ptr(&self) -> CfRef {
            self.0.as_ptr()
        }

        fn string(text: &str) -> Option<Self> {
            let length = isize::try_from(text.len()).ok()?;
            // SAFETY: text supplies length readable UTF-8 bytes.
            Self::from_create_or_copy(unsafe {
                CFStringCreateWithBytes(ptr::null(), text.as_ptr(), length, UTF8, 0)
            })
        }

        fn read_string(&self) -> Option<String> {
            // SAFETY: self owns a live CF object. Check its type before CFString calls.
            unsafe {
                if CFGetTypeID(self.as_ptr()) != CFStringGetTypeID() {
                    return None;
                }
                let length = CFStringGetLength(self.as_ptr());
                let mut units = vec![0; usize::try_from(length).ok()?];
                if length > 0 {
                    CFStringGetCharacters(
                        self.as_ptr(),
                        CfRange {
                            location: 0,
                            length,
                        },
                        units.as_mut_ptr(),
                    );
                }
                String::from_utf16(&units).ok()
            }
        }
    }

    impl Drop for OwnedCf {
        fn drop(&mut self) {
            // SAFETY: self owns one live reference.
            unsafe { CFRelease(self.as_ptr()) };
        }
    }

    struct Element(OwnedCf);

    // AXUIElement references identify remote objects and support calls from
    // worker threads. Moving or sharing this owned reference never mutates it.
    unsafe impl Send for Element {}
    unsafe impl Sync for Element {}

    impl Element {
        fn focused() -> Option<Self> {
            // SAFETY: Create returns an owned system-wide AX element.
            let system = Self(OwnedCf::from_create_or_copy(unsafe {
                AXUIElementCreateSystemWide()
            })?);
            let element = system.copy("AXFocusedUIElement")?;
            // SAFETY: element is a live CF object.
            if unsafe { CFGetTypeID(element.as_ptr()) != AXUIElementGetTypeID() } {
                return None;
            }
            let element = Self(element);
            element.set_timeout();
            Some(element)
        }

        fn set_timeout(&self) {
            // SAFETY: self holds a live AX element.
            unsafe { AXUIElementSetMessagingTimeout(self.0.as_ptr(), 0.15) };
        }

        fn copy(&self, name: &str) -> Option<OwnedCf> {
            self.copy_checked(name).ok().flatten()
        }

        fn copy_checked(&self, name: &str) -> Result<Option<OwnedCf>, ()> {
            let name = OwnedCf::string(name).ok_or(())?;
            let mut value = ptr::null();
            // SAFETY: self and name have the required types and value is a writable out pointer.
            let error = unsafe {
                AXUIElementCopyAttributeValue(self.0.as_ptr(), name.as_ptr().cast(), &mut value)
            };
            match error {
                0 => OwnedCf::from_create_or_copy(value).map(Some).ok_or(()),
                AX_ERROR_ATTRIBUTE_UNSUPPORTED | AX_ERROR_NO_VALUE => Ok(None),
                _ => Err(()),
            }
        }

        fn subrole(&self) -> Result<Option<String>, ()> {
            self.copy_checked("AXSubrole")?
                .map(|value| value.read_string().ok_or(()))
                .transpose()
        }

        fn allows_text_replacement(&self) -> bool {
            self.subrole()
                .is_ok_and(|role| role.as_deref() != Some(SECURE_TEXT_FIELD))
        }

        fn text(&self, name: &str) -> Option<String> {
            self.copy(name)?.read_string()
        }

        fn range(&self) -> Option<CfRange> {
            let value = self.copy(SELECTED_RANGE)?;
            let mut range = CfRange::default();
            // SAFETY: value is a live CF object. After type checking, AXValueGetValue
            // verifies the payload kind before writing a CFRange to range.
            unsafe {
                if CFGetTypeID(value.as_ptr()) != AXValueGetTypeID()
                    || AXValueGetValue(
                        value.as_ptr(),
                        AX_VALUE_CF_RANGE,
                        ptr::from_mut(&mut range).cast(),
                    ) == 0
                {
                    return None;
                }
            }
            (range.location >= 0 && range.length >= 0).then_some(range)
        }

        fn is_focused(&self) -> bool {
            Self::focused().is_some_and(|focused| {
                // SAFETY: both references own live AX elements.
                unsafe { CFEqual(self.0.as_ptr(), focused.0.as_ptr()) != 0 }
            })
        }

        fn identity(&self) -> Option<FocusedElementIdentity> {
            let mut pid = 0;
            // SAFETY: self owns a live AX element and pid is a writable out parameter.
            if unsafe { AXUIElementGetPid(self.0.as_ptr(), &mut pid) } != 0 {
                return None;
            }
            Some(FocusedElementIdentity {
                pid,
                role: self.text("AXRole")?,
                subrole: self.subrole().ok()?,
                identifier: self.text("AXIdentifier"),
                description: self.text("AXDescription"),
            })
        }

        fn is_settable(&self, name: &OwnedCf) -> Result<bool, i32> {
            let mut settable = 0;
            // SAFETY: name is a CFString, and settable is a writable Boolean.
            let error = unsafe {
                AXUIElementIsAttributeSettable(self.0.as_ptr(), name.as_ptr(), &mut settable)
            };
            match error {
                0 => Ok(settable != 0),
                AX_ERROR_ATTRIBUTE_UNSUPPORTED | AX_ERROR_NOT_IMPLEMENTED => Ok(false),
                _ => Err(error),
            }
        }

        fn set(&self, name: &OwnedCf, value: &OwnedCf) -> i32 {
            // SAFETY: self is a live AX element, name is a CFString, and value is a live CF object.
            unsafe { AXUIElementSetAttributeValue(self.0.as_ptr(), name.as_ptr(), value.as_ptr()) }
        }
    }

    fn range_value(range: CfRange) -> Option<OwnedCf> {
        // SAFETY: the payload points to an initialized CFRange of the requested type.
        OwnedCf::from_create_or_copy(unsafe {
            AXValueCreate(AX_VALUE_CF_RANGE, ptr::from_ref(&range).cast())
        })
    }

    /// The exact AX element, value, and UTF-16 selection at recording start.
    /// Keep the reference so two fields with identical roles and text cannot
    /// be mistaken for one another.
    pub(crate) struct CommandTarget {
        element: Arc<Element>,
        value: String,
        range: CfRange,
    }

    impl CommandTarget {
        pub(crate) fn capture() -> Option<Self> {
            let element = Arc::new(Element::focused()?);
            if !Self::allows_commands(&element) {
                return None;
            }
            let value = element.text(VALUE)?;
            let range = element.range()?;
            let target = Self {
                element,
                value,
                range,
            };
            target.is_current().then_some(target)
        }

        fn allows_commands(element: &Element) -> bool {
            let mut pid = 0;
            // The system-wide AX focus can outlive a frontmost application change.
            // SAFETY: element owns a live AX element and pid is a writable out parameter.
            let status = unsafe { AXUIElementGetPid(element.0.as_ptr(), &mut pid) };
            status == 0
                && NSWorkspace::sharedWorkspace()
                    .frontmostApplication()
                    .is_some_and(|frontmost| frontmost.processIdentifier() == pid)
                && !crate::secure_input::is_enabled_now()
                && element.allows_text_replacement()
                && element.text("AXRole").is_some_and(|role| {
                    matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox")
                })
        }

        pub(crate) fn is_current(&self) -> bool {
            self.matches_range(self.range)
        }

        fn matches_range(&self, range: CfRange) -> bool {
            Self::allows_commands(&self.element)
                && self.element.text(VALUE).as_ref() == Some(&self.value)
                && self.element.range() == Some(range)
                && self.element.is_focused()
                && !crate::secure_input::is_enabled_now()
        }

        pub(crate) fn selected_text(&self) -> Option<&str> {
            let start = utf16_byte_offset(&self.value, self.range.location as usize)?;
            let end = utf16_byte_offset(
                &self.value,
                self.range.location.checked_add(self.range.length)? as usize,
            )?;
            Some(&self.value[start..end])
        }

        pub(crate) fn matches_snapshot(&self, other: &Self) -> bool {
            // Both references own live AX elements.
            let same_element =
                unsafe { CFEqual(self.element.0.as_ptr(), other.element.0.as_ptr()) != 0 };
            same_element && self.range == other.range && self.value == other.value
        }

        pub(crate) fn after_replacing_selection(&self, text: &str) -> Option<Self> {
            self.after_replacement(self.range, text)
        }

        fn after_replacement(&self, range: CfRange, text: &str) -> Option<Self> {
            let start = utf16_byte_offset(&self.value, range.location as usize)?;
            let end = utf16_byte_offset(
                &self.value,
                range.location.checked_add(range.length)? as usize,
            )?;
            let mut value = self.value.clone();
            value.replace_range(start..end, text);
            let range = CfRange {
                location: range
                    .location
                    .checked_add(isize::try_from(text.encode_utf16().count()).ok()?)?,
                length: 0,
            };
            let target = Self {
                element: Arc::clone(&self.element),
                value,
                range,
            };
            target.is_current().then_some(target)
        }

        pub(crate) fn replace_selection(
            &self,
            text: &str,
            is_active: impl Fn() -> bool,
        ) -> Result<(), String> {
            let attribute =
                OwnedCf::string(SELECTED_TEXT).ok_or("Could not create AX text attribute")?;
            let replacement =
                OwnedCf::string(text).ok_or("Could not create AX replacement text")?;
            if self.element.is_settable(&attribute) != Ok(true)
                || !self.is_current()
                || !is_active()
                || !text_write_result(self.element.set(&attribute, &replacement))?
            {
                return Err("Could not verify or replace the original text selection".into());
            }
            Ok(())
        }

        pub(crate) fn replace_suffix(
            &self,
            expected: &str,
            replacement: &str,
            is_active: impl Fn() -> bool,
        ) -> Result<Option<Self>, String> {
            let Some((start, length)) =
                verify_trailing_utf16_range(&self.value, self.range.location as usize, expected)
            else {
                return Err("The last insertion has changed".into());
            };
            if self.range.length != 0 || length == 0 {
                return Err("The last insertion has changed".into());
            }
            let range = CfRange {
                location: start as isize,
                length: length as isize,
            };
            let attribute =
                OwnedCf::string(SELECTED_RANGE).ok_or("Could not create AX range attribute")?;
            let selected = range_value(range).ok_or("Could not create AX deletion range")?;
            let original = range_value(self.range).ok_or("Could not create AX caret range")?;
            let text =
                OwnedCf::string(SELECTED_TEXT).ok_or("Could not create AX text attribute")?;
            let replacement_value =
                OwnedCf::string(replacement).ok_or("Could not create AX replacement text")?;
            if self.element.is_settable(&attribute) != Ok(true)
                || self.element.is_settable(&text) != Ok(true)
                || !self.is_current()
                || !is_active()
                || !text_write_result(self.element.set(&attribute, &selected))?
            {
                return Err("Could not select the last insertion".into());
            }

            if self.matches_range(range)
                && self.element.text(SELECTED_TEXT).as_deref() == Some(expected)
                && is_active()
                && text_write_result(self.element.set(&text, &replacement_value))?
            {
                return Ok(self.after_replacement(range, replacement));
            }
            if self.matches_range(range) {
                self.element.set(&attribute, &original);
            }
            Err("Could not verify or remove the last insertion".into())
        }
    }

    pub(crate) fn read_selected_text() -> Option<String> {
        let element = Element::focused()?;
        if crate::secure_input::is_enabled_now() || !element.allows_text_replacement() {
            return None;
        }
        element.text(SELECTED_TEXT)
    }

    pub(crate) fn replace_selected_text(
        expected_selected: &str,
        new_text: &str,
    ) -> Result<AxReplaceOutcome, String> {
        use AxReplaceOutcome::{Replaced, SelectionChanged, Unsupported};

        if expected_selected.is_empty() {
            return Ok(SelectionChanged);
        }
        let Some(element) = Element::focused() else {
            return Ok(Unsupported);
        };
        if !element.allows_text_replacement() {
            return Ok(SelectionChanged);
        }
        let selected = element.text(SELECTED_TEXT);
        if selected
            .as_deref()
            .is_some_and(|text| text != expected_selected)
        {
            return Ok(SelectionChanged);
        }
        let range = element.range();
        if range.is_some_and(|range| range.length == 0) {
            return Ok(SelectionChanged);
        }
        let name = OwnedCf::string(SELECTED_TEXT).ok_or("Could not create AX attribute name")?;
        let replacement =
            OwnedCf::string(new_text).ok_or("Could not create AX replacement text")?;
        let settable = element
            .is_settable(&name)
            .map_err(|error| format!("Could not check Accessibility text replacement: {error}"))?;
        if !element.is_focused()
            || !element.allows_text_replacement()
            || range.is_some_and(|range| element.range() != Some(range))
        {
            return Ok(SelectionChanged);
        }

        match element.text(SELECTED_TEXT).as_deref() {
            Some(text) if text != expected_selected => return Ok(SelectionChanged),
            None if selected.is_some() || settable => return Ok(SelectionChanged),
            _ => {}
        }
        if !settable {
            return Ok(Unsupported);
        }
        match element.set(&name, &replacement) {
            0 => Ok(Replaced),
            AX_ERROR_ATTRIBUTE_UNSUPPORTED | AX_ERROR_NOT_IMPLEMENTED => Ok(Unsupported),
            error => Err(format!(
                "Could not confirm the Accessibility text replacement: {error}"
            )),
        }
    }

    pub(crate) fn focused_element_identity() -> Option<FocusedElementIdentity> {
        let element = Element::focused()?;
        let identity = element.identity()?;
        element.is_focused().then_some(identity)
    }

    fn text_write_result(status: i32) -> Result<bool, String> {
        match status {
            0 => Ok(true),
            // A timed-out target may have received the write. Do not retry via paste.
            AX_ERROR_CANNOT_COMPLETE => {
                Err("Could not confirm the Accessibility text replacement".into())
            }
            _ => Ok(false),
        }
    }

    pub(crate) fn replace_trailing_text_at_caret(
        identity: &FocusedElementIdentity,
        expected: &str,
        new_text: &str,
        is_current: impl Fn() -> bool,
    ) -> Result<bool, String> {
        let Some(element) = Element::focused() else {
            return Ok(false);
        };
        if identity.subrole.as_deref() == Some(SECURE_TEXT_FIELD)
            || expected.is_empty()
            || element.identity().as_ref() != Some(identity)
        {
            return Ok(false);
        }
        let (Some(value), Some(caret)) = (element.text(VALUE), element.range()) else {
            return Ok(false);
        };
        if caret.length != 0 {
            return Ok(false);
        }
        let Some((start, length)) =
            verify_trailing_utf16_range(&value, caret.location as usize, expected)
        else {
            return Ok(false);
        };
        // Both components fit in CFIndex because they are bounded by caret.location.
        let range = CfRange {
            location: start as isize,
            length: length as isize,
        };
        let range_name =
            OwnedCf::string(SELECTED_RANGE).ok_or("Could not create AX range attribute")?;
        let text_name =
            OwnedCf::string(SELECTED_TEXT).ok_or("Could not create AX text attribute")?;
        let target = range_value(range).ok_or("Could not create AX selection range")?;
        let original = range_value(caret).ok_or("Could not create AX caret range")?;
        let replacement =
            OwnedCf::string(new_text).ok_or("Could not create AX replacement text")?;
        if element.is_settable(&text_name) != Ok(true)
            || element.is_settable(&range_name) != Ok(true)
            || !element.is_focused()
            || element.text(VALUE).as_ref() != Some(&value)
            || element.range() != Some(caret)
            || !is_current()
        {
            return Ok(false);
        }

        let range_status = element.set(&range_name, &target);
        let result = if range_status == 0
            && element.is_focused()
            && element.text(VALUE).as_ref() == Some(&value)
            && element.range() == Some(range)
            && element.allows_text_replacement()
            && element.text(SELECTED_TEXT).as_deref() == Some(expected)
            && is_current()
        {
            text_write_result(element.set(&text_name, &replacement))
        } else {
            Ok(false)
        };

        if range_status == 0 && result == Ok(false) && element.set(&range_name, &original) != 0 {
            return Err("Could not restore the original Accessibility caret".into());
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::verify_trailing_utf16_range as verify;

    #[test]
    fn matches_exact_text_before_caret() {
        assert_eq!(verify("prefix draft suffix", 12, "draft"), Some((7, 5)));
        assert_eq!(verify("до привет", 9, "привет"), Some((3, 6)));
        assert_eq!(verify("a\nb\nrest", 4, "a\nb\n"), Some((0, 4)));
        assert_eq!(verify("draft ", 6, "draft "), Some((0, 6)));
    }

    #[test]
    fn uses_utf16_offsets_and_rejects_split_surrogates() {
        assert_eq!(verify("a😀🚀b", 5, "😀🚀"), Some((1, 4)));
        assert_eq!(verify("a😀b", 4, "b"), Some((3, 1)));
        assert_eq!(verify("a😀b", 2, "a"), None);
        assert_eq!(verify("a😀b", 3, "b"), None);
    }

    #[test]
    fn rejects_mismatches_and_invalid_carets() {
        assert_eq!(verify("draft", 5, "Draft"), None);
        assert_eq!(verify("draft", 4, "draft"), None);
        assert_eq!(verify("draft", 6, "draft"), None);
        assert_eq!(verify("draft", usize::MAX, "draft"), None);
        assert_eq!(verify("draft", 0, ""), Some((0, 0)));
    }
}
