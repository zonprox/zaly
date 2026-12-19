//! Standalone auxiliary Media Viewer window (`MediaViewerWindowView`):
//! independent resizable window with persisted bounds, media metadata footer,
//! inline quoted comment composer with Emoji/Sticker picker, and real-time Related Replies panel.

mod composer;
mod replies_panel;
mod window;

pub use window::{
    MediaViewerWindowView, close_media_viewer_window, reset_media_viewer_window_global,
    sync_media_viewer_window,
};
