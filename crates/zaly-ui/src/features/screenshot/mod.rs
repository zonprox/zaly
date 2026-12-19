//! Built-in 1:1 fullscreen multi-monitor screenshot annotation editor with zoomable magnifier
//! loupe, pixel-level alignment, full annotation toolkit, and inline local OCR.

mod canvas;
mod state;
mod toolbar;
mod window;

pub use window::{
    ScreenshotEditorView, close_screenshot_editor_window, is_screenshot_editor_open,
    open_screenshot_editor_window, reset_screenshot_editor_global,
};
