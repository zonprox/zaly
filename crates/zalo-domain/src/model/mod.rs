//! Pure domain models and DTOs for Zaly.

pub mod auth;
pub mod call;
pub mod conversation;
pub mod document;
pub mod group;
pub mod media;
pub mod message;
pub mod productivity;
pub mod settings;
pub mod social;
pub mod sticker;

pub use auth::{AuthResult, MeProfile, QrPhase, QrState, SessionSecretsMeta, SessionStatus};
pub use call::{
    AudioDeviceInfo, AudioDeviceLists, CallHistoryBadge, CallSnapshot, CallState, DevicePrefs,
    GroupCallMember, GroupCallSnapshot, GroupCallState, GroupMediaSessionInfo, GroupRingInfo,
    IncomingCallInfo, IncomingCallPopup, LiveFrame, VideoDeviceInfo,
};
pub use conversation::{
    AccountStorageSummary, ConvLabel, ConversationRow, LabelState, PinnedItem, SyncProgress,
    Thread, ThreadInteractionStat, ThreadStorageRow,
};
pub use document::{
    DocumentKind, DocumentPageImage, DocumentPreviewError, DocumentSheet, DocumentSource,
    DocxBlock, DocxRun, MAX_JSON_DEPTH, MAX_OOXML_ENTRIES, MAX_OOXML_ENTRY_BYTES,
    MAX_OOXML_TOTAL_BYTES, MAX_PDF_PREVIEW_PAGES, MAX_PDF_TEXT_PAGES, MAX_PREVIEW_BYTES,
    MAX_SPREADSHEET_COLS, MAX_SPREADSHEET_ROWS, MAX_SPREADSHEET_SHEETS, MAX_SVG_RENDER_DIM,
    MAX_TEXT_PREVIEW_CHARS, MAX_TEXT_PREVIEW_LINES, MAX_XML_DEPTH, MAX_XML_NODES, ParsedDocument,
};
pub use group::{
    GroupInfo, GroupLinkInfo, GroupMember, GroupMemberIndex, GroupSettings, GroupSettingsPatch,
};
pub use media::{
    LightboxItem, LightboxState, LinkMeta, LocalFileRow, Media, MediaArchive, MediaFile, MediaLink,
    MediaPhoto, PendingAttachment, PhotoGroupMeta, PreparedVoiceAudio, SendPhotoGroupMeta,
    SentMessageAck, UploadError, UploadKind, UploadPlan,
};
pub use message::{
    Attachment, FmtOp, FolderAttachmentMeta, HiddenMsgItem, MentionSpan, Message, MsgReceiptReport,
    MsgStatusEntry, ParsedRichPaste, PendingSendPayload, QuoteMeta, Reaction, RecalledOriginal,
    ReceiptOverall, RichBlock, RichCard, RichGreeting, RichInline, RichLink, RichMessage,
    RichOaInfo, RichPasteSpan, RichSource, RichSpan, RichTextStyle, RtfDocument, RtfLine,
    RtfListKind, RtfRun, RtfStyleSpan, SearchHit, SendQuote,
};
pub use productivity::{
    PollEvent, PollEventKind, PollHistoryEntry, PollInfo, PollModalState, PollOption, Reminder,
    TodoItem,
};
pub use settings::{
    DisplayInfo, DockRevealMode, InstallKind, ShellSettings, ShellSettingsPatch, StartupWindowPlan,
    UI_SCALE_PRESETS, UpdatePhase, UpdateRelease, UpdateState, WallpaperConfig, WindowGeometry,
    WindowState, default_quick_react_bar, default_quick_replies, sanitize_sound_file_name,
    sanitize_ui_scale_pct,
};
pub use social::{FriendItem, FriendRequest, NotificationItem, UserMini, UserProfileDetail};
pub use sticker::{
    EmojiEntry, EmojiFontSource, EmojiPack, EmojiPart, GifItem, PacksFile, RecentSticker,
    StickerHit, StickerPack, StickerSpriteMeta, sticker_url,
};
