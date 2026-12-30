//! Shared UI state enums, DTOs, and GPUI events for `zaly-state`.

use std::collections::HashMap;

use gpui::AnyWindowHandle;
use zalo_domain::model as domain;
pub use zalo_domain::model::conversation::SyncProgress;
pub use zalo_domain::model::settings::DisplayInfo;

pub use super::doc_preview::{MAX_DOC_CACHE_BYTES, MAX_DOC_CACHE_ENTRIES};

#[derive(Clone, Debug, PartialEq)]
pub struct PendingAttachment {
    pub path: String,
    pub name: String,
    pub preview_url: String,
    pub is_image: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MainTab {
    #[default]
    Messages = 0,
    Contacts = 1,
    Notifications = 2,
    Trash = 3,
}

impl MainTab {
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Contacts,
            2 => Self::Notifications,
            3 => Self::Trash,
            _ => Self::Messages,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SidebarFilter {
    #[default]
    All = 0,
    Unread = 1,
    Groups = 2,
}

impl SidebarFilter {
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Unread,
            2 => Self::Groups,
            _ => Self::All,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ContactsTab {
    #[default]
    Friends = 0,
    Groups = 1,
    Requests = 2,
    FindByPhone = 3,
}

impl ContactsTab {
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Groups,
            2 => Self::Requests,
            3 => Self::FindByPhone,
            _ => Self::Friends,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SettingsTab {
    #[default]
    General = 0,
    Appearance = 1,
    Sound = 2,
    Privacy = 3,
    CaptureOcr = 4,
    Hotkeys = 5,
    QuickReply = 6,
    Data = 7,
    System = 8,
}

impl SettingsTab {
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Appearance,
            2 => Self::Sound,
            3 => Self::Privacy,
            4 => Self::CaptureOcr,
            5 => Self::Hotkeys,
            6 => Self::QuickReply,
            7 => Self::Data,
            8 => Self::System,
            _ => Self::General,
        }
    }

    pub const fn as_key(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Appearance => "appearance",
            Self::Sound => "sound",
            Self::Privacy => "privacy",
            Self::CaptureOcr => "capture_ocr",
            Self::Hotkeys => "hotkeys",
            Self::QuickReply => "quick_reply",
            Self::Data => "data",
            Self::System => "system",
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "appearance" => Self::Appearance,
            "sound" => Self::Sound,
            "privacy" => Self::Privacy,
            "capture_ocr" => Self::CaptureOcr,
            "hotkeys" => Self::Hotkeys,
            "quick_reply" => Self::QuickReply,
            "data" => Self::Data,
            "system" => Self::System,
            _ => Self::General,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToastState {
    pub message: String,
    pub error: bool,
    pub seq: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionBurst {
    pub seq: u64,
    pub msg_key: String,
    pub icon: String,
}

/// Normalized per-URL media rotation angles (`0 | 90 | 180 | 270`).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MediaRotation {
    pub angles: HashMap<String, u32>,
}

impl MediaRotation {
    pub fn get(&self, key: &str) -> u32 {
        zalo_content::preview::rot_get(&self.angles, key)
    }

    pub fn set(&mut self, key: &str, deg: u32) {
        zalo_content::preview::rot_set(&mut self.angles, key, deg);
    }

    pub fn clear(&mut self) {
        self.angles.clear();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SideCtxTarget {
    Poll {
        poll: domain::PollInfo,
        ts: i64,
    },
    Reminder {
        id: String,
        title: String,
        ts: i64,
        creator: String,
    },
    Pinned {
        id: String,
        msg_id: String,
        cli_id: String,
        ts: i64,
        sender: String,
        title: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SideCtxMenu {
    pub target: SideCtxTarget,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct MsgPreviewModalState {
    pub title: String,
    pub sender: String,
    pub body: String,
    pub url: String,
    pub ts: i64,
    pub hint: String,
    pub restore_item: Option<domain::HiddenMsgItem>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct ReminderDetailState {
    pub id: String,
    pub title: String,
    pub creator: String,
    pub created_ts: i64,
    pub due_text: String,
    pub due_ts: i64,
    pub repeat_label: String,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct MsgDetailState {
    pub idx: usize,
    pub loading: bool,
    pub entries: Vec<domain::MsgStatusEntry>,
    pub error: Option<String>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct GroupInvitePreviewState {
    pub url: String,
    pub loading: bool,
    pub joining: bool,
    pub info: Option<domain::GroupLinkInfo>,
    pub error: Option<String>,
    pub seq: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PickerTarget {
    #[default]
    MainComposer,
    MediaViewer,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ActiveModal {
    Sync,
    Storage,
    ContactManager {
        tab: usize,
    },
    Profile,
    CreateGroup,
    InviteGroup,
    GroupPopup {
        settings: bool,
        members: bool,
    },
    GroupCallPick,
    GroupCallInvite,
    LabelManager,
    PollCreate {
        prefill: Option<domain::PollInfo>,
    },
    PollDetail {
        modal: Box<domain::PollModalState>,
        edit: bool,
    },
    ReminderDetail(ReminderDetailState),
    MsgDetail(MsgDetailState),
    MsgPreview(Box<MsgPreviewModalState>),
    DocumentPreview,
    ReactDetail(usize),
    Forward {
        msg_idx: Option<usize>,
        batch: Option<Vec<usize>>,
        search: String,
    },
    PersonCard(domain::GroupMember),
    AddFriendGreeting {
        uid: String,
        name: String,
        avatar: String,
        default_msg: String,
    },
    StickerPreview(i64),
    AddToGroup(String),
    ConfirmThreadAction {
        tid: String,
        kind: String,
        label: String,
    },
    HideConversation {
        tid: String,
        name: String,
    },
    GroupInvitePreview,
    LogoutConfirm,
    QuitConfirm,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ActiveMenu {
    Message {
        idx: usize,
        x: f64,
        y: f64,
        more: bool,
        single_tile: bool,
    },
    Thread {
        tid: String,
        x: f64,
        y: f64,
        mute_sub: bool,
    },
    StrangersGroup {
        x: f64,
        y: f64,
    },
    SideCtx(SideCtxMenu),
    ChatHeader,
    SideFilter,
    QuickReact {
        msg_idx: usize,
        at: (f64, f64),
        more_open: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatScrollRequest {
    Bottom,
    ToIndex(usize),
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct CallUi {
    pub call_id: u64,
    pub peer_uid: String,
    pub name: String,
    pub avatar: String,
    pub state: String,
    pub video: bool,
    pub cam_on: bool,
    pub sharing_screen: bool,
    pub peer_cam_on: bool,
    pub peer_muted: bool,
    pub muted: bool,
    pub speaker_off: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub error: String,
    pub started_ms: i64,
    pub has_remote_video: bool,
    pub video_w: u32,
    pub video_h: u32,
    pub is_portrait: bool,
    pub portrait_streak: u8,
    pub has_local_video: bool,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct GroupMemberUi {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub muted: bool,
    pub video: bool,
    pub call_state: i64,
    pub me: bool,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct GroupUi {
    pub call_id: String,
    pub conv_id: String,
    pub host_id: String,
    pub name: String,
    pub avatar: String,
    pub state: String,
    pub video: bool,
    pub muted: bool,
    pub speaker_off: bool,
    pub cam_on: bool,
    pub sharing_screen: bool,
    pub started_ms: i64,
    pub error: String,
    pub members: Vec<GroupMemberUi>,
    pub speaking: Vec<u32>,
    pub has_media: bool,
    pub count: i64,
    pub minimized: bool,
    pub maximized: bool,
}

impl GroupUi {
    pub fn incoming(&self) -> bool {
        self.state == "incoming"
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct IncomingPopupState {
    pub call_id: String,
    pub peer_uid: String,
    pub name: String,
    pub avatar: String,
    pub video: bool,
    pub is_group: bool,
    pub quick_replies: Vec<String>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub enum ActiveCallSnapshot {
    #[default]
    None,
    OneToOne(CallUi),
    Group(GroupUi),
}

impl ActiveCallSnapshot {
    pub fn is_active(&self) -> bool {
        match self {
            Self::None => false,
            Self::OneToOne(c) => c.state != "incoming" && c.state != "incoming-ended",
            Self::Group(g) => g.state != "incoming" && g.state != "incoming-ended",
        }
    }

    pub fn is_ended(&self) -> bool {
        match self {
            Self::None => true,
            Self::OneToOne(c) => c.state == "ended" || c.state == "incoming-ended",
            Self::Group(g) => g.state == "ended" || g.state == "incoming-ended",
        }
    }
}

/// Instance-owned call window handles replacing `static` `RefCell`/`OnceLock` globals.
#[derive(Clone, Debug, Default)]
pub struct CallWindowRegistry {
    pub incoming_window: Option<AnyWindowHandle>,
    pub active_window: Option<AnyWindowHandle>,
    pub latest_incoming: Option<IncomingPopupState>,
    pub latest_active: ActiveCallSnapshot,
    pub active_programmatic_close: bool,
    pub incoming_programmatic_close: bool,
}

pub fn is_video_media_url(url: &str) -> bool {
    let low = url.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    let path = low.split('?').next().unwrap_or(&low);
    low.contains("video-stal")
        || low.contains(".dlmd.me/")
        || low.contains("zalo-video")
        || path.ends_with(".mp4")
        || path.ends_with(".mov")
        || path.ends_with(".webm")
        || path.ends_with(".mkv")
        || path.ends_with(".m4v")
}

pub fn photo_is_video(kind: &str) -> bool {
    let k = kind.to_ascii_lowercase();
    k.contains("video") || k == "mp4" || k == "mov"
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct LightboxItem {
    pub url: String,
    pub thumb: String,
    pub video: bool,
    pub thread_id: String,
    pub msg_id: String,
    pub cli_id: String,
    pub sender: String,
    pub sender_uid: String,
    pub mine: bool,
    pub ts: i64,
    pub caption: String,
}

impl LightboxItem {
    pub fn photo(url: String) -> Self {
        let video = is_video_media_url(&url);
        Self {
            thumb: if video { String::new() } else { url.clone() },
            url,
            video,
            ..Default::default()
        }
    }

    pub fn media(url: String, thumb: String, video: bool) -> Self {
        let is_vid = video || is_video_media_url(&url);
        let safe_thumb = if !thumb.is_empty() && !is_video_media_url(&thumb) {
            thumb
        } else if !is_vid {
            url.clone()
        } else {
            String::new()
        };
        Self {
            url,
            thumb: safe_thumb,
            video: is_vid,
            ..Default::default()
        }
    }
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct LightboxState {
    pub items: Vec<LightboxItem>,
    pub index: usize,
}

impl LightboxState {
    pub fn current(&self) -> Option<&LightboxItem> {
        self.items.get(self.index)
    }

    pub fn clamp_index(&self, i: usize) -> usize {
        i.min(self.items.len().saturating_sub(1))
    }
}

/// App-level events emitted on scoped GPUI entities for views/windows to react to.
#[derive(Clone, Debug)]
pub enum AppEvent {
    StateChanged,
    ScrollChatBottom,
    ScrollChatToIndex(usize),
    ScrollSidebarTop,
    LoggedInChanged(bool),
    FocusMainWindow,
    OpenSettingsWindow(Option<SettingsTab>),
    CloseSettingsWindow,
    SyncMediaViewerWindow,
    QuitApp,
    SyncIncomingCallWindow(Option<IncomingPopupState>),
    SyncActiveCallWindow(ActiveCallSnapshot),
    MediaCacheUpdated(String),
    ComposerInsertText(String),
    MediaViewerInsertText(String),
    ComposerSetDraft(String),
    FocusComposer,
    StartScreenshotCapture(domain::CaptureMode),
    OpenScreenshotEditor {
        monitor: std::sync::Arc<domain::CapturedMonitor>,
        hide_was_active: bool,
    },
    RestoreAfterScreenshot,
}
