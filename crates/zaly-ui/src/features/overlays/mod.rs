//! Window-root overlay views: lightbox, context/quick-react menus, details, and global modals.

pub mod doc_preview;
mod doc_preview_body;
pub mod lightbox;
mod lightbox_bars;
mod lightbox_stage;
mod lightbox_video;
pub mod media_viewer;
pub mod menus;
pub mod modals;
pub mod ocr_panel;

pub use doc_preview::DocumentPreviewModalView;
pub use lightbox::LightboxView;
pub use media_viewer::{
    MediaViewerWindowView, close_media_viewer_window, reset_media_viewer_window_global,
    sync_media_viewer_window,
};
pub use menus::{
    render_message_detail, render_message_menu, render_reaction_detail, render_side_context_menu,
    render_strangers_group_menu, render_thread_context_menu,
};
pub use modals::{GlobalModalsView, open_add_friend_greeting_modal, render_global_modals};
pub use ocr_panel::render_ocr_result_overlay;
