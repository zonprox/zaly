//! Scoped GPUI entity stores replacing the legacy monolithic `AppStore`.

pub mod call;
pub mod chat;
pub mod composer;
pub mod composer_fmt;
mod composer_fmt_compile;
pub mod composer_paste;
pub mod conversation;
pub mod doc_preview;
pub mod info;
pub mod overlay;
pub mod picker;
pub mod session;
pub mod settings;
pub mod social;
pub mod types;

pub use call::{CallDevicesSnapshot, CallStore};
pub use chat::{ChatStore, MSG_WINDOW_KEEP, MSG_WINDOW_MAX, POLL_CACHE_CAP, SelectedMsgKey};
pub use composer::ComposerStore;
pub use composer_fmt::{ComposerFmt, FmtOp, ParsedRichPaste, RichSpan, RichTextStyle};
pub use composer_paste::{parse_html_to_rich_paste, parse_markdown_to_rich_paste};
pub use conversation::ConversationStore;
pub use doc_preview::{
    CachedDocumentPreview, CachedPdfPage, DOC_ZOOM_MAX, DOC_ZOOM_MIN, DocumentPreviewCache,
    DocumentPreviewPhase, DocumentPreviewSession, MAX_DOC_CACHE_BYTES, MAX_DOC_CACHE_ENTRIES,
    clamp_doc_zoom,
};
pub use info::{CachedPersonExtra, GROUP_INFO_CACHE_CAP, InfoStore};
pub use overlay::OverlayStore;
pub use picker::PickerStore;
pub use session::SessionStore;
pub use settings::SettingsStore;
pub use social::{NOTIFS_READ_IDS_CAP, SocialStore};
pub use types::*;
