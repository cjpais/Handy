use super::{Context, Sources, TextUnavailable};
use atspi::{
    proxy::{accessible::ObjectRefExt, proxy_ext::ProxyExt},
    AccessibilityConnection, MatchType, ObjectMatchRule, Role, SortOrder, State,
};
use image::{Rgba, RgbaImage};
use x11rb::{
    connection::Connection,
    image::{Image, PixelLayout},
    protocol::xproto::{AtomEnum, ConnectionExt},
};

/// Query the accessibility bus on the capture worker, outside the recording path.
pub(super) fn read_text(sources: Sources, context: &mut Context) -> Result<(), TextUnavailable> {
    tauri::async_runtime::block_on(focused_text(sources, context))
}

/// Ask the active window for its focused descendant. Other applications can
/// retain a focused child even after their window has lost focus.
async fn focused_text(sources: Sources, context: &mut Context) -> Result<(), TextUnavailable> {
    let bus = AccessibilityConnection::new()
        .await
        .map_err(|_| TextUnavailable::Unsupported)?;
    let root = bus
        .root_accessible_on_registry()
        .await
        .map_err(|_| TextUnavailable::Unsupported)?;
    let apps = root
        .get_children()
        .await
        .map_err(|_| TextUnavailable::Unsupported)?;
    for app in apps {
        let Ok(app) = app.as_accessible_proxy(bus.connection()).await else {
            continue;
        };
        let Ok(windows) = app.get_children().await else {
            continue;
        };
        for window in windows {
            let Ok(window) = window.as_accessible_proxy(bus.connection()).await else {
                continue;
            };
            if !window
                .get_state()
                .await
                .is_ok_and(|state| state.contains(State::Active))
            {
                continue;
            }
            let proxies = window
                .proxies()
                .await
                .map_err(|_| TextUnavailable::Unsupported)?;
            let collection = proxies
                .collection()
                .await
                .map_err(|_| TextUnavailable::Unsupported)?;
            let rule = ObjectMatchRule::builder()
                .states([State::Focused], MatchType::All)
                .build();
            let matches = collection
                .get_matches(rule, SortOrder::Canonical, 0, true)
                .await
                .map_err(|_| TextUnavailable::Unsupported)?;
            for item in matches {
                let Ok(element) = item.as_accessible_proxy(bus.connection()).await else {
                    continue;
                };
                let role = element
                    .get_role()
                    .await
                    .map_err(|_| TextUnavailable::Unsupported)?;
                if role == Role::PasswordText {
                    return Err(TextUnavailable::Password);
                }
                let Ok(proxies) = element.proxies().await else {
                    continue;
                };
                let Ok(text) = proxies.text().await else {
                    continue;
                };
                if sources.field
                    && element
                        .get_state()
                        .await
                        .is_ok_and(|s| s.contains(State::Editable))
                {
                    context.field = text.get_text(0, -1).await.unwrap_or_default();
                }
                if sources.selected {
                    let mut selections = Vec::new();
                    for i in 0..text.get_n_selections().await.unwrap_or_default() {
                        if let Ok((start, end)) = text.get_selection(i).await {
                            if let Ok(selection) = text.get_text(start, end).await {
                                selections.push(selection);
                            }
                        }
                    }
                    context.selected = selections.join("\n");
                }
                return Ok(());
            }
        }
    }
    Err(TextUnavailable::Unsupported)
}

/// Read the X11 window drawable directly. A Wayland session cannot reliably
/// identify the active native window through XWayland.
pub(super) fn focused_window() -> Option<(u32, impl FnOnce() -> Option<RgbaImage>)> {
    if crate::utils::is_wayland() {
        return None;
    }
    let (conn, index) = x11rb::connect(None).ok()?;
    let screen = conn.setup().roots.get(index)?;
    let active = conn
        .intern_atom(true, b"_NET_ACTIVE_WINDOW")
        .ok()?
        .reply()
        .ok()?
        .atom;
    let property = conn
        .get_property(false, screen.root, active, AtomEnum::WINDOW, 0, 1)
        .ok()?
        .reply()
        .ok()?;
    let window = property.value32()?.next()?;
    Some((window, move || window_image(conn, index, window)))
}

/// Restrict the read to the original X11 window while it still has focus.
fn window_image(conn: impl Connection, index: usize, window: u32) -> Option<RgbaImage> {
    let screen = conn.setup().roots.get(index)?;
    let geometry = conn.get_geometry(window).ok()?.reply().ok()?;
    let (image, visual) = Image::get(&conn, window, 0, 0, geometry.width, geometry.height).ok()?;
    let visual = screen
        .allowed_depths
        .iter()
        .flat_map(|d| &d.visuals)
        .find(|v| v.visual_id == visual)?;
    let layout = PixelLayout::from_visual_type(*visual).ok()?;
    Some(RgbaImage::from_fn(
        geometry.width.into(),
        geometry.height.into(),
        |x, y| {
            let (r, g, b) = layout.decode(image.get_pixel(x as u16, y as u16));
            Rgba([(r >> 8) as u8, (g >> 8) as u8, (b >> 8) as u8, 255])
        },
    ))
}
