use super::{Context, Sources, TextUnavailable};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationValuePattern,
    UIA_EditControlTypeId, UIA_TextEditPatternId, UIA_TextPatternId, UIA_ValuePatternId,
};

/// Balance COM initialization after the accessibility objects have been released.
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

/// Read the current selection independently of the document. Some edit controls
/// expose their whole value only through ValuePattern.
pub(super) fn read_text(sources: Sources, context: &mut Context) -> Result<(), TextUnavailable> {
    // All COM objects are created, used and released on this worker thread.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(|_| TextUnavailable::Unsupported)?;
        let _apartment = Apartment;
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                .map_err(|_| TextUnavailable::Unsupported)?;
        let focused = automation
            .GetFocusedElement()
            .map_err(|_| TextUnavailable::Unsupported)?;
        if focused
            .CurrentIsPassword()
            .map_err(|_| TextUnavailable::Unsupported)?
            .as_bool()
        {
            return Err(TextUnavailable::Password);
        }
        let pattern = focused
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok();
        if sources.selected {
            if let Some(ranges) = pattern.as_ref().and_then(|p| p.GetSelection().ok()) {
                context.selected = (0..ranges.Length().unwrap_or_default())
                    .filter_map(|i| {
                        ranges
                            .GetElement(i)
                            .ok()?
                            .GetText(-1)
                            .ok()
                            .map(|s| s.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
            }
        }
        if sources.field {
            let value = focused
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok();
            let editable = focused.CurrentControlType().ok() == Some(UIA_EditControlTypeId)
                || focused.GetCurrentPattern(UIA_TextEditPatternId).is_ok()
                || value
                    .as_ref()
                    .is_some_and(|v| v.CurrentIsReadOnly().is_ok_and(|b| !b.as_bool()));
            if editable {
                context.field = pattern
                    .and_then(|p| p.DocumentRange().ok()?.GetText(-1).ok())
                    .or_else(|| value?.CurrentValue().ok())
                    .map(|s| s.to_string())
                    .unwrap_or_default();
            }
        }
    }
    Ok(())
}
