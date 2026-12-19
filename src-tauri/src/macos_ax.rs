#[cfg(any(target_os = "macos", test))]
fn verify_trailing_utf16_range(
    value: &str,
    caret_utf16: usize,
    expected: &str,
) -> Option<(usize, usize)> {
    let length = expected.encode_utf16().count();
    let start = caret_utf16.checked_sub(length)?;
    let byte_offset = |offset| {
        let mut units = 0;
        for (index, ch) in value.char_indices() {
            if units >= offset {
                return (units == offset).then_some(index);
            }
            units += ch.len_utf16();
        }
        (units == offset).then_some(value.len())
    };
    let actual = &value[byte_offset(start)?..byte_offset(caret_utf16)?];
    (actual == expected).then_some((start, length))
}

#[cfg(target_os = "macos")]
pub(crate) use platform::{
    read_selected_text, replace_selected_text, replace_trailing_text_at_caret,
};

#[cfg(not(target_os = "macos"))]
pub(crate) fn read_selected_text() -> Option<String> {
    None
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn replace_selected_text(_: &str, _: &str) -> Result<bool, String> {
    Ok(false)
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn replace_trailing_text_at_caret(_: &str, _: &str) -> Result<bool, String> {
    Ok(false)
}

#[cfg(target_os = "macos")]
mod platform {
    use super::verify_trailing_utf16_range;
    use objc2_foundation::NSString;
    use std::{ffi::c_void, ptr, ptr::NonNull};

    type CfRef = *const c_void;
    const UTF8: u32 = 0x0800_0100;
    const AX_VALUE_CF_RANGE: u32 = 4;
    const AX_ERROR_CANNOT_COMPLETE: i32 = -25204;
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

    impl Element {
        fn focused() -> Option<Self> {
            // SAFETY: Create returns an owned system-wide AX element.
            let system = Self(OwnedCf::from_create_or_copy(unsafe {
                AXUIElementCreateSystemWide()
            })?);
            system.set_timeout();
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
            let name = OwnedCf::string(name)?;
            let mut value = ptr::null();
            // SAFETY: self and name have the required types and value is a writable out pointer.
            let error = unsafe {
                AXUIElementCopyAttributeValue(self.0.as_ptr(), name.as_ptr().cast(), &mut value)
            };
            (error == 0)
                .then(|| OwnedCf::from_create_or_copy(value))
                .flatten()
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

        fn is_settable(&self, name: &OwnedCf) -> bool {
            let mut settable = 0;
            // SAFETY: name is a CFString, and settable is a writable Boolean.
            let error = unsafe {
                AXUIElementIsAttributeSettable(self.0.as_ptr(), name.as_ptr(), &mut settable)
            };
            error == 0 && settable != 0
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

    struct FocusedElementSnapshot {
        element: Element,
        role: Option<String>,
        subrole: Option<String>,
        selected_text: Option<String>,
        value: Option<String>,
        range: Option<CfRange>,
    }

    impl FocusedElementSnapshot {
        fn capture() -> Option<Self> {
            let element = Element::focused()?;
            Some(Self {
                role: element.text("AXRole"),
                subrole: element.text("AXSubrole"),
                selected_text: element.text(SELECTED_TEXT),
                value: element.text(VALUE),
                range: element.range(),
                element,
            })
        }

        fn can_edit(&self) -> bool {
            self.role.is_some() && self.subrole.as_deref() != Some("AXSecureTextField")
        }
    }

    pub(crate) fn read_selected_text() -> Option<String> {
        Element::focused()?.text(SELECTED_TEXT)
    }

    pub(crate) fn replace_selected_text(
        expected_selected: &str,
        new_text: &str,
    ) -> Result<bool, String> {
        let Some(snapshot) = FocusedElementSnapshot::capture() else {
            return Ok(false);
        };
        let element = &snapshot.element;
        if expected_selected.is_empty()
            || !snapshot.can_edit()
            || snapshot.selected_text.as_deref() != Some(expected_selected)
        {
            return Ok(false);
        }
        let name = OwnedCf::string(SELECTED_TEXT).ok_or("Could not create AX attribute name")?;
        let replacement =
            OwnedCf::string(new_text).ok_or("Could not create AX replacement text")?;
        if !element.is_settable(&name)
            || !element.is_focused()
            || snapshot
                .range
                .is_some_and(|range| element.range() != Some(range))
            || element.text(SELECTED_TEXT).as_deref() != Some(expected_selected)
        {
            return Ok(false);
        }
        text_write_result(element.set(&name, &replacement))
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
        expected: &str,
        new_text: &str,
    ) -> Result<bool, String> {
        let Some(snapshot) = FocusedElementSnapshot::capture() else {
            return Ok(false);
        };
        let (Some(value), Some(caret)) = (&snapshot.value, snapshot.range) else {
            return Ok(false);
        };
        if !snapshot.can_edit() || caret.length != 0 || expected.is_empty() {
            return Ok(false);
        }
        let Some((start, length)) =
            verify_trailing_utf16_range(value, caret.location as usize, expected)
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
        let element = &snapshot.element;
        if !element.is_settable(&text_name)
            || !element.is_settable(&range_name)
            || !element.is_focused()
            || element.text(VALUE).as_ref() != Some(value)
            || element.range() != Some(caret)
        {
            return Ok(false);
        }

        let range_status = element.set(&range_name, &target);
        let result = if range_status == 0
            && element.is_focused()
            && element.text(VALUE).as_ref() == Some(value)
            && element.range() == Some(range)
            && element.text(SELECTED_TEXT).as_deref() == Some(expected)
        {
            text_write_result(element.set(&text_name, &replacement))
        } else {
            Ok(false)
        };

        // Restore the caret after a failed write only if our staged selection
        // and the underlying text are still present.
        if result != Ok(true)
            && element.text(VALUE).as_ref() == Some(value)
            && element.range() == Some(range)
            && element.set(&range_name, &original) != 0
        {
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
