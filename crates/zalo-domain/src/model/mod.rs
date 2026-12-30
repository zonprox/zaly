//! Pure domain models and DTOs for Zaly.

pub mod annotate;
pub mod auth;
pub mod call;
pub mod capture;
pub mod conversation;
pub mod document;
pub mod group;
pub mod media;
pub mod message;
pub mod productivity;
pub mod settings;
pub mod social;
pub mod sticker;

pub use annotate::{
    AnnotationColor, AnnotationItem, AnnotationTool, ArrowGeometry, CropRect, arrow_hit_test,
    build_callout_svg_path, compute_arrow_geometry,
};
pub use auth::{
    AccountProfileSummary, AccountProfileTarget, MAX_MULTI_ACCOUNTS, MeProfile, QrPhase, QrState,
    SessionStatus, TrayAccountEntry,
};
pub use call::{
    AudioDeviceLists, CallSnapshot, CallState, DevicePrefs, GroupCallMember, GroupCallSnapshot,
    GroupCallState, IncomingCallInfo, LiveFrame, VideoDeviceInfo,
};
pub use capture::{
    CaptureMode, CapturedMonitor, HotkeyAvailability, OcrLanguagePack, OcrPackStatus, OcrResult,
    OcrTextLine, default_screenshot_hide_hotkey, default_screenshot_hotkey, sanitize_hotkey_combo,
};
pub use conversation::{
    AccountStorageSummary, ConvLabel, ConversationRow, DEFAULT_MY_DOCUMENTS_NAME, LabelState,
    PinnedItem, SyncProgress, Thread, ThreadInteractionStat, ThreadStorageRow,
    resolve_cloud_display_name,
};
pub use document::{
    DocumentKind, DocumentPageImage, DocumentPreviewError, DocumentSheet, DocumentSource,
    DocxBlock, DocxRun, MAX_JSON_DEPTH, MAX_OOXML_ENTRIES, MAX_OOXML_ENTRY_BYTES,
    MAX_OOXML_TOTAL_BYTES, MAX_PDF_PREVIEW_PAGES, MAX_PDF_TEXT_PAGES, MAX_PREVIEW_BYTES,
    MAX_SPREADSHEET_COLS, MAX_SPREADSHEET_ROWS, MAX_SPREADSHEET_SHEETS, MAX_SVG_RENDER_DIM,
    MAX_TEXT_PREVIEW_CHARS, MAX_TEXT_PREVIEW_LINES, MAX_XML_DEPTH, MAX_XML_NODES, ParsedDocument,
};
pub use group::{GroupInfo, GroupLinkInfo, GroupMember, GroupMemberIndex, GroupSettings};
pub use media::{
    LightboxItem, LightboxState, LinkMeta, LocalFileRow, MediaArchive, MediaFile, MediaLink,
    MediaPhoto, PendingAttachment, PhotoGroupMeta, PreparedVoiceAudio, SendPhotoGroupMeta,
    SentMessageAck, UploadError, UploadKind, UploadPlan,
};
pub use message::{
    Attachment, ChatSearchFilter, FmtOp, FolderAttachmentMeta, HiddenMsgItem, MentionSpan, Message,
    MsgReceiptReport, MsgStatusEntry, ParsedRichPaste, PendingSendPayload, QuoteMeta, Reaction,
    RecalledOriginal, ReceiptOverall, RichBlock, RichCard, RichGreeting, RichInline, RichLink,
    RichMessage, RichOaInfo, RichPasteSpan, RichSource, RichSpan, RichTextStyle, RtfDocument,
    RtfLine, RtfListKind, RtfRun, RtfStyleSpan, SearchHit, SearchMediaKindFilter, SearchTimeFilter,
    SendQuote,
};
pub use productivity::{
    PollEvent, PollEventKind, PollHistoryEntry, PollInfo, PollModalState, PollOption, Reminder,
    TodoItem,
};
pub use settings::{
    DisplayInfo, DockRevealMode, InstallKind, ShellSettings, ShellSettingsPatch, StartupWindowPlan,
    UI_SCALE_PRESETS, UpdatePhase, UpdateRelease, UpdateState, WallpaperConfig, WindowGeometry,
    default_quick_react_bar, default_quick_replies, sanitize_sound_file_name,
    sanitize_ui_scale_pct,
};
pub use social::{FriendItem, FriendRequest, NotificationItem, UserMini, UserProfileDetail};
pub use sticker::{
    EmojiEntry, EmojiFontSource, EmojiPack, EmojiPart, GifItem, PacksFile, RecentSticker,
    StickerAsset, StickerFetchHint, StickerHit, StickerPack, StickerSpriteMeta,
    sticker_archive_url, sticker_sprite_url, sticker_url,
};
