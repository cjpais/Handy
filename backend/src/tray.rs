//! Swift owns the menu bar. Rust tracks dictation ownership even with the icon hidden.
use crate::{runtime::Backend, settings};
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
        let _ = app.emit("tray-state", state);
    }
}

pub fn dictation_in_progress(app: &Backend) -> bool {
    *app.state::<TrayState>()
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        != TrayIconState::Idle
}

pub fn refresh_tray_icon(app: &Backend) {
    let _ = app.emit("tray-refresh", ());
}

pub fn update_tray_menu(app: &Backend) {
    app.state::<Arc<crate::events::UiEventBus>>()
        .publish_model_state_changed();
}

/// Whether Handy shows a tray (menu bar) icon: the setting is on and `--no-tray`
/// wasn't passed. See AGENTS.md "Window and tray behavior".
pub fn tray_enabled(settings: &settings::AppSettings, cli: &crate::cli::CliArgs) -> bool {
    settings.show_tray_icon && !cli.no_tray
}

pub fn tray_enabled_for(app: &Backend) -> bool {
    tray_enabled(&settings::get_settings(app), app.state())
}

pub fn set_tray_visibility(app: &Backend, visible: bool) {
    let _ = app.emit("tray-visibility", visible);
}

pub fn starts_hidden(settings: &settings::AppSettings, cli: &crate::cli::CliArgs) -> bool {
    cli.start_hidden || settings.start_hidden
}

#[cfg(test)]
mod startup_tests {
    use super::{starts_hidden, tray_enabled};
    use crate::cli::CliArgs;
    use crate::settings::get_default_settings;

    fn case(tray_setting: bool, hidden_setting: bool, no_tray: bool, start_hidden: bool) -> bool {
        let mut settings = get_default_settings();
        settings.show_tray_icon = tray_setting;
        settings.start_hidden = hidden_setting;
        let cli = CliArgs {
            no_tray,
            start_hidden,
            ..Default::default()
        };
        starts_hidden(&settings, &cli)
    }

    #[test]
    fn no_tray_flag_turns_the_tray_off() {
        let settings = get_default_settings();
        assert!(tray_enabled(&settings, &CliArgs::default()));
        let cli = CliArgs {
            no_tray: true,
            ..Default::default()
        };
        assert!(!tray_enabled(&settings, &cli));
    }

    #[test]
    fn start_hidden_with_tray() {
        assert!(!case(true, false, false, false));
        assert!(case(true, true, false, false));
        assert!(case(true, false, false, true));
    }

    #[test]
    fn start_hidden_flag_is_honored_without_tray() {
        assert!(case(false, false, false, true));
        assert!(case(true, false, true, true));
    }

    #[test]
    fn dock_supports_start_hidden_without_a_menu_bar_icon() {
        assert!(case(false, true, false, false));
        assert!(case(true, true, true, false));
    }
}
