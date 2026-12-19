//! Native OS window frame / titlebar theme synchronization (Windows DWM dark mode & caption color).

#[cfg(target_os = "windows")]
mod windows;

/// Synchronize native OS window titlebar appearance (dark/light mode, caption background, and
/// caption text colors) for all visible top-level windows belonging to this process.
pub fn sync_native_window_theme(is_dark: bool, caption_rgb: u32, text_rgb: u32) {
    #[cfg(target_os = "windows")]
    windows::sync_all_process_windows(is_dark, caption_rgb, text_rgb);

    #[cfg(not(target_os = "windows"))]
    let _ = (is_dark, caption_rgb, text_rgb);
}
