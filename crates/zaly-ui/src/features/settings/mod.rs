//! Settings modal, tabs (General, Privacy, Sound, Quick Reply, System, Features matrix),
//! history sync dialog, storage management modal, and own profile modal.

use gpui::{App, Window};
use zalo_domain::model::settings::ShellSettingsPatch;
use zaly_state::AppRegistry;

use crate::design::theme::sync_gpui_component_theme_from_settings;

pub mod modal;
mod modal_actions;
pub mod profile_modal;
mod storage_cards;
pub mod storage_modal;
mod storage_rows;
pub mod sync_modal;
pub mod tabs;
pub mod window;

pub use modal::{SettingsModalView, render_settings_modal};
pub use profile_modal::{ProfileModalView, render_profile_modal};
pub use storage_modal::{StorageModalView, render_storage_modal};
pub use sync_modal::render_sync_modal;
pub use window::{
    SettingsWindowView, close_settings_window, is_settings_window_open,
    open_or_focus_settings_window, reset_settings_window_global,
};

/// Persist a typed shell-settings patch via `PlatformShell` and synchronize theme/stores.
pub(super) fn apply_shell_patch(
    patch: ShellSettingsPatch,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let _ = reg.update_shell_settings(&patch, cx);
    let (sett_snap, sys_dark) = {
        let s = reg.settings.read(cx);
        (s.shell_settings.clone(), s.system_is_dark)
    };
    let mut tmp = zaly_state::SettingsStore::new(sett_snap, Default::default());
    tmp.system_is_dark = sys_dark;
    sync_gpui_component_theme_from_settings(&tmp, window, cx);
}
