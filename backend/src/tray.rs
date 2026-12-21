//! Swift owns the menu bar. Rust tracks dictation ownership even with the icon hidden.
use crate::runtime::Backend;
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayIconState {
    #[default]
    Idle,
    Recording,
    Transcribing,
}

#[derive(Default)]
pub struct TrayState(Mutex<TrayIconState>);

impl TrayState {
    pub fn new() -> Self {
        Self::default()
    }
}

pub fn set_tray_state(app: &Backend, state: TrayIconState) {
    let mut current = app
        .state::<TrayState>()
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *current != state {
        *current = state;
    }
}

pub fn dictation_in_progress(app: &Backend) -> bool {
    *app.state::<TrayState>()
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        != TrayIconState::Idle
}

pub fn update_tray_menu(app: &Backend) {
    app.state::<Arc<crate::events::UiEventBus>>()
        .publish_model_state_changed();
}
