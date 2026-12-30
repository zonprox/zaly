#![deny(unsafe_code)]
//! Pure GPUI design system and vertical feature-sliced views for Zaly.

pub mod design;
pub mod features;

pub use features::call::{
    ActiveCallWindowView, IncomingCallWindowView, IncomingWindowManager, focus_active_call_window,
    sync_active_call_window, sync_incoming_window,
};
pub use features::overlays::media_viewer::{
    MediaViewerWindowView, close_media_viewer_window, reset_media_viewer_window_global,
    sync_media_viewer_window,
};
pub use features::screenshot::{
    ScreenshotEditorView, close_screenshot_editor_window, is_screenshot_editor_open,
    open_screenshot_editor_window,
};
pub use features::settings::{
    SettingsWindowView, close_settings_window, is_settings_window_open,
    open_or_focus_settings_window,
};
pub use features::shell::RootShell;

/// Reset all scoped GPUI UI globals on session reset or logout.
pub fn reset_ui_globals(cx: &mut gpui::App) {
    design::media_bridge::reset_ui_globals(cx);
    features::call::reset_call_window_globals(cx);
    features::overlays::media_viewer::reset_media_viewer_window_global(cx);
    features::screenshot::reset_screenshot_editor_global(cx);
    features::settings::reset_settings_window_global(cx);
    features::shell::reset_shell_globals(cx);
}
