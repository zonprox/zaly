//! Desktop shell composition: left navigation rail, 3-pane [`RootShell`], and toast banner.

mod activity;
mod dock_peek;
mod dock_pill;
mod overlays_layer;
pub mod rail;
mod rail_account_menu;
pub mod root;
pub(crate) mod shortcuts;
mod subscriptions;
pub mod toast;

pub use rail::{rail_tab_label, render_rail, reset_rail_globals};
pub use root::RootShell;
pub(crate) use subscriptions::displays_as_rects;
pub use toast::render_toast;
pub(crate) use zaly_state::clamp_window_rect_to_monitors;

/// Reset scoped shell globals when switching accounts or clearing UI state.
pub fn reset_shell_globals(cx: &mut gpui::App) {
    reset_rail_globals(cx);
    activity::reset_auto_lock_global(cx);
}
