use super::{Context, Sources, TextUnavailable};
use accessibility::{AXAttribute, AXUIElement, AXUIElementAttributes};
use core_foundation::string::CFString;

/// Read both attributes from the same element without sending keystrokes or
/// disturbing the pasteboard. A selection can also be in a read-only view.
pub(super) fn read_text(sources: Sources, context: &mut Context) -> Result<(), TextUnavailable> {
    let focused = AXUIElement::system_wide()
        .attribute(&AXAttribute::new(&CFString::new("AXFocusedUIElement")))
        .ok()
        .and_then(|value| value.downcast_into::<AXUIElement>())
        .ok_or(TextUnavailable::Unsupported)?;
    if focused
        .subrole()
        .is_ok_and(|role| role == "AXSecureTextField")
    {
        return Err(TextUnavailable::Password);
    }
    if sources.field
        && focused.role().is_ok_and(|role| {
            matches!(
                role.to_string().as_str(),
                "AXTextField" | "AXTextArea" | "AXComboBox"
            )
        })
    {
        if let Some(text) = focused
            .value()
            .ok()
            .and_then(|v| v.downcast_into::<CFString>())
        {
            context.field = text.to_string();
        }
    }
    if sources.selected {
        if let Some(text) = focused
            .attribute(&AXAttribute::new(&CFString::new("AXSelectedText")))
            .ok()
            .and_then(|v| v.downcast_into::<CFString>())
        {
            context.selected = text.to_string();
        }
    }
    Ok(())
}
