//! Message, attachment, reaction, quote, rich OA/ZInstant, and RTF models.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::i18n::{Lang, t};

/// Attachment metadata attached to a [`Message`].
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Attachment {
    /// `image` | `video` | `gif` | `file` | `voice` | `location` | `link` | `call`
    pub kind: String,
    pub url: String,
    pub thumb: String,
    /// Original URL (`href|hdUrl|rawUrl`) for full-res images, GIFs, and videos.
    pub href: String,
    pub title: String,
    pub size: i64,
    pub detail: String,
}

/// Aggregated emoji reaction pill on a message.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Reaction {
    pub icon: String,
    pub emoji: String,
    pub count: usize,
    pub users: String,
    /// Deduplicated UIDs that reacted with this icon.
    pub uids: Vec<String>,
}

/// `@user` or `@All` mention span with UTF-16 offsets (`pos`, `len`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionSpan {
    pub uid: String,
    pub pos: usize,
    pub len: usize,
}

/// Pre-parsed reply/quote metadata attached to a [`Message`].
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct QuoteMeta {
    pub owner: String,
    pub owner_id: String,
    pub msg: String,
    pub msg_id: String,
    pub cli_id: String,
    pub ts: i64,
    pub thumb: String,
    pub media_type: String,
}

/// Outbound quote payload passed when sending a reply message.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct SendQuote {
    pub from_uid: String,
    pub owner: String,
    pub msg_id: String,
    pub cli_id: String,
    pub msg_type: String,
    pub msg: String,
    pub ts: i64,
    pub attach: Option<Attachment>,
}

/// Compiled UTF-16 Zalo RTF style entry (`{start, len, st}`).
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct RtfStyleSpan {
    pub start: usize,
    pub len: usize,
    pub st: String,
}

/// Origin of rich OA / ZInstant content; determines whether HTML hydration is needed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RichSource {
    ActionText,
    ZinstantLocal,
    ZinstantHtml,
    WebLink,
    #[default]
    OAWebcontent,
}

/// Inline text span inside a [`RichInline`] sequence.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct RichSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    /// Sanitized HTTP(S) link URL; `None` if not a link.
    pub href: Option<String>,
}

/// Sequence of inline rich text spans.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct RichInline(pub Vec<RichSpan>);

impl RichInline {
    /// Construct a single-span [`RichInline`] with collapsed whitespace.
    pub fn from_text(text: impl Into<String>) -> Self {
        let collapsed: String = text.into().split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            return Self(Vec::new());
        }
        Self(vec![RichSpan {
            text: collapsed,
            bold: false,
            italic: false,
            href: None,
        }])
    }

    /// Flattened plain text of the inline sequence.
    pub fn plain(&self) -> String {
        self.0
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .concat()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|s| s.text.trim().is_empty())
    }
}

/// Block-level content element of a rich OA / ZInstant card.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum RichBlock {
    Heading(RichInline),
    Paragraph(RichInline),
    Image {
        url: String,
        alt: String,
    },
    Button {
        label: String,
        url: String,
        action: String,
        #[serde(default)]
        payload: String,
    },
    List(Vec<RichInline>),
    Table(Vec<(String, String)>),
}

/// Secondary link extracted from `href` / `<a>`.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct RichLink {
    pub label: String,
    pub url: String,
}

/// Nested link-card item in an OA payload (`items[]`).
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct RichCard {
    pub title: String,
    pub description: String,
    pub url: String,
    pub image: String,
}

/// OA broadcast metadata extracted from `bundle_data`.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct RichOaInfo {
    pub broadcast_id: String,
    pub icons: Vec<String>,
    pub show_reaction: bool,
    pub template_kind: String,
    pub template_id: String,
}

/// Zalo welcome / birthday e-card greeting model.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct RichGreeting {
    pub bg_url: String,
    pub avatar_url: String,
    pub friend_uid: String,
    pub action_label: String,
    pub cat_id: i64,
    pub sticker_id: i64,
    pub sticker_type: i64,
    pub stickers: Vec<(i64, i64, i64)>,
    pub is_new_friend: bool,
    pub is_birthday: bool,
}

/// Decoded rich OA / ZInstant message model.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct RichMessage {
    pub title: String,
    pub subtitle: String,
    pub logo: String,
    pub logo_dark: Option<String>,
    pub banner: String,
    pub banner_dark: Option<String>,
    pub blocks: Vec<RichBlock>,
    pub links: Vec<RichLink>,
    pub cards: Vec<RichCard>,
    pub data_url: String,
    pub oa: Option<RichOaInfo>,
    pub greeting: Option<RichGreeting>,
    pub source: RichSource,
}

impl RichMessage {
    /// Returns `true` when no displayable field or metadata is present.
    pub fn is_empty(&self) -> bool {
        self.title.is_empty()
            && self.subtitle.is_empty()
            && self.logo.is_empty()
            && self.banner.is_empty()
            && self.blocks.is_empty()
            && self.links.is_empty()
            && self.cards.is_empty()
            && self.data_url.is_empty()
            && self.oa.is_none()
            && self.greeting.is_none()
    }

    /// Whether the UI has meaningful content to render (rich bubble vs. text bubble).
    pub fn renderable(&self) -> bool {
        !(self.title.is_empty()
            && self.subtitle.is_empty()
            && self.logo.is_empty()
            && self.banner.is_empty()
            && self.blocks.is_empty()
            && self.links.is_empty()
            && self.cards.is_empty()
            && self.data_url.is_empty()
            && self.greeting.is_none())
    }
}

/// List style for a line inside an [`RtfDocument`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RtfListKind {
    #[default]
    None,
    Unordered,
    Ordered,
}

/// Formatted text run inside an [`RtfLine`].
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RtfRun {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub color: Option<String>,
    pub bg_color: Option<String>,
    pub font_size: Option<u8>,
}

/// Single paragraph/line inside an [`RtfDocument`].
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RtfLine {
    pub runs: Vec<RtfRun>,
    pub list: RtfListKind,
    pub indent: u16,
}

/// Safe model for Zalo RTF (`action: "rtf"`) and ZStyle cards.
#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RtfDocument {
    pub lines: Vec<RtfLine>,
    pub card_bg: Option<String>,
    pub card_fg: Option<String>,
    /// `1` = Important, `2` = Urgent.
    pub urgency: i64,
}

impl RtfDocument {
    pub fn is_renderable(&self) -> bool {
        !self.lines.is_empty()
            && self
                .lines
                .iter()
                .any(|l| l.runs.iter().any(|r| !r.text.is_empty()))
    }
}

/// Character formatting attribute set for rich-text composition.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RichTextStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// `None` = default (14px), `Some(13)` = Small (`f_13`), `Some(18)` = Large (`f_18`).
    pub font_size: Option<u8>,
    /// Hex code without `#` (e.g., `"db342e"`, `"f27806"`, `"f7b503"`, `"15a85f"`).
    pub color: Option<String>,
}

impl RichTextStyle {
    pub fn is_empty(&self) -> bool {
        !self.bold
            && !self.italic
            && !self.underline
            && !self.strike
            && self.font_size.is_none()
            && self.color.as_deref().unwrap_or("").is_empty()
    }

    pub fn to_zalo_token_string(&self) -> String {
        let mut tokens = Vec::new();
        if self.bold {
            tokens.push("b".to_string());
        }
        if self.italic {
            tokens.push("i".to_string());
        }
        if self.underline {
            tokens.push("u".to_string());
        }
        if self.strike {
            tokens.push("s".to_string());
        }
        if let Some(sz) = self.font_size {
            tokens.push(format!("f_{sz}"));
        }
        if let Some(hex) = self.color.as_deref().filter(|s| !s.is_empty()) {
            tokens.push(format!("c_{hex}"));
        }
        tokens.join(",")
    }
}

/// Formatted span indexed by UTF-8 byte offsets (`start < end`) in a composer draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RichPasteSpan {
    pub start: usize,
    pub end: usize,
    pub style: RichTextStyle,
}

/// Formatting operation applied to the active selection or upcoming typing style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FmtOp {
    ToggleBold,
    ToggleItalic,
    ToggleUnderline,
    ToggleStrike,
    ToggleFontSize(u8),
    SetColor(Option<String>),
}

/// Parsed rich content from clipboard HTML or Markdown for Rich Text (`Aa`) paste.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParsedRichPaste {
    pub text: String,
    pub spans: Vec<RichPasteSpan>,
    pub line_lists: BTreeMap<usize, u8>,
}

/// Preserved original payload of a recalled message for Anti-Recall inline display.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct RecalledOriginal {
    pub kind: String,
    pub text: String,
    pub attachment: Option<Attachment>,
    /// `(sticker_id, cat_id)`
    pub sticker: Option<(i64, i64)>,
    pub quote: Option<QuoteMeta>,
    pub rich: Option<RichMessage>,
    pub rtf: Option<RtfDocument>,
    /// Verified local disk path in the account's media vault (offline fallback after CDN expiry).
    #[serde(default)]
    pub local_path: String,
}

/// Stored outbound message payload retained on failure to allow one-click retry.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct PendingSendPayload {
    pub text: String,
    #[serde(default)]
    pub mentions: Vec<MentionSpan>,
    #[serde(default)]
    pub quote: Option<SendQuote>,
    #[serde(default)]
    pub styles: Vec<RtfStyleSpan>,
}

/// Metadata for a Zalo PC folder attachment (`fType == 1`).
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct FolderAttachmentMeta {
    pub file_count: usize,
    #[serde(default)]
    pub fdata_json: String,
    #[serde(default)]
    pub local_source_dir: Option<String>,
}

/// Flattened, render-ready chat message model.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub cli_id: String,
    pub text: String,
    pub ts: i64,
    pub mine: bool,
    pub sender: String,
    pub sender_uid: String,
    pub kind: String,
    /// Raw JSON content (used for forwarding with original message type).
    pub raw: String,
    pub attachment: Option<Attachment>,
    pub quote: Option<QuoteMeta>,
    /// `(sticker_id, cat_id)`
    pub sticker: Option<(i64, i64)>,
    pub starred: bool,
    pub reactions: Vec<Reaction>,
    /// UID -> reactor display name.
    pub reaction_users: HashMap<String, String>,
    pub mentions: Vec<MentionSpan>,
    pub pending: bool,
    pub failed: bool,
    pub rich: Option<RichMessage>,
    pub rtf: Option<RtfDocument>,
    pub delivered: bool,
    pub seen: bool,
    pub hidden: bool,
    /// `true` when this message has been recalled (`chat.undo` / `recall`).
    #[serde(default)]
    pub recalled: bool,
    /// Epoch ms when the recall notice was recorded locally (`0` if unknown).
    #[serde(default)]
    pub recalled_at: i64,
    /// Decoded original content captured prior to recall (Anti-Recall).
    #[serde(default)]
    pub recalled_original: Option<Box<RecalledOriginal>>,
    /// Retained outbound payload when sending failed so the user can retry cleanly.
    #[serde(default)]
    pub failed_payload: Option<PendingSendPayload>,
    /// Folder attachment metadata for Zalo PC folder messages (`fType == 1`).
    #[serde(default)]
    pub folder_meta: Option<FolderAttachmentMeta>,
}

/// Per-recipient message delivery / read status row.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct MsgStatusEntry {
    pub uid: String,
    pub name: String,
    pub avatar: String,
    pub seen_msg_id: i64,
    pub deliver_msg_id: i64,
    pub updated_ts: i64,
}

/// Overall receipt classification for an outbound message.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReceiptOverall {
    #[default]
    Sent,
    Pending,
    Failed,
    Delivered,
    Seen,
}

impl ReceiptOverall {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Pending => "pending",
            Self::Failed => "failed",
            Self::Delivered => "delivered",
            Self::Seen => "seen",
        }
    }

    pub const fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Sent => t(lang, "Đã gửi", "Sent"),
            Self::Pending => t(lang, "Đang gửi…", "Sending…"),
            Self::Failed => t(lang, "Gửi thất bại", "Failed"),
            Self::Delivered => t(lang, "Đã nhận", "Delivered"),
            Self::Seen => t(lang, "Đã xem", "Seen"),
        }
    }
}

/// Detailed receipt breakdown for a message across recipients.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct MsgReceiptReport {
    pub overall: ReceiptOverall,
    pub seen: Vec<MsgStatusEntry>,
    pub delivered: Vec<MsgStatusEntry>,
    pub unseen: Vec<MsgStatusEntry>,
}

/// Media kind filter for in-conversation message search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMediaKindFilter {
    #[default]
    All,
    Photo,
    Video,
    File,
    Link,
    Voice,
}

impl SearchMediaKindFilter {
    pub const ALL: &'static [Self] = &[
        Self::All,
        Self::Photo,
        Self::Video,
        Self::File,
        Self::Link,
        Self::Voice,
    ];

    pub const fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::All => t(lang, "Tất cả", "All"),
            Self::Photo => t(lang, "Ảnh", "Photo"),
            Self::Video => t(lang, "Video", "Video"),
            Self::File => t(lang, "Tệp", "File"),
            Self::Link => t(lang, "Liên kết", "Link"),
            Self::Voice => t(lang, "Thoại", "Voice"),
        }
    }
}

/// Time range filter for in-conversation message search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchTimeFilter {
    #[default]
    Any,
    Today,
    Last7Days,
    Last30Days,
    Custom {
        from_ms: i64,
        to_ms: i64,
    },
}

impl SearchTimeFilter {
    pub const fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Any => t(lang, "Mọi lúc", "All time"),
            Self::Today => t(lang, "Hôm nay", "Today"),
            Self::Last7Days => t(lang, "7 ngày", "7 days"),
            Self::Last30Days => t(lang, "30 ngày", "30 days"),
            Self::Custom { .. } => t(lang, "Tùy chỉnh", "Custom"),
        }
    }
}

/// Combined filter criteria for in-conversation message search.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatSearchFilter {
    pub kind: SearchMediaKindFilter,
    pub sender_uid: Option<String>,
    pub time: SearchTimeFilter,
}

impl ChatSearchFilter {
    /// Returns `true` when no media kind, sender, or time filter is active.
    pub fn is_default(&self) -> bool {
        self.kind == SearchMediaKindFilter::All
            && self
                .sender_uid
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            && self.time == SearchTimeFilter::Any
    }
}

/// Full-text search hit inside local message history.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchHit {
    pub thread_id: String,
    pub msg_id: String,
    pub cli_id: String,
    pub sender: String,
    pub text: String,
    pub ts: i64,
    pub mine: bool,
    pub sender_uid: String,
    pub msg_type: String,
    pub media_url: String,
    pub thumb_url: String,
    pub preceding_text: String,
    pub preceding_sender: String,
    pub preceding_ts: i64,
}

/// Hidden, trashed, or recalled message item shown in the Trash / Hidden viewer.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct HiddenMsgItem {
    pub thread_id: String,
    pub thread_name: String,
    pub msg_id: String,
    pub cli_id: String,
    pub sender: String,
    pub text: String,
    pub ts: i64,
    pub mine: bool,
    pub hidden: bool,
    pub trashed: bool,
    pub recalled: bool,
    pub msg_type: String,
    pub orig_type: String,
    pub file_title: String,
    pub file_url: String,
    pub file_size: i64,
    pub media_url: String,
    pub media_thumb: String,
    pub media_is_video: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_serde_roundtrip_preserves_rich_and_rtf() {
        let msg = Message {
            id: "1001".into(),
            cli_id: "2002".into(),
            text: "Hello".into(),
            ts: 1_700_000_000_000,
            mine: true,
            sender: "Me".into(),
            sender_uid: "99".into(),
            kind: "webchat".into(),
            mentions: vec![MentionSpan {
                uid: "123".into(),
                pos: 0,
                len: 4,
            }],
            rtf: Some(RtfDocument {
                lines: vec![RtfLine {
                    runs: vec![RtfRun {
                        text: "Hello".into(),
                        bold: true,
                        ..Default::default()
                    }],
                    list: RtfListKind::None,
                    indent: 0,
                }],
                card_bg: Some("#ffffff".into()),
                card_fg: Some("#111111".into()),
                urgency: 1,
            }),
            ..Default::default()
        };
        let json = serde_json::to_string(&msg).unwrap();
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn receipt_overall_label_supports_vi_and_en() {
        assert_eq!(ReceiptOverall::Sent.label(Lang::Vi), "Đã gửi");
        assert_eq!(ReceiptOverall::Sent.label(Lang::En), "Sent");
        assert_eq!(ReceiptOverall::Pending.label(Lang::Vi), "Đang gửi…");
        assert_eq!(ReceiptOverall::Pending.label(Lang::En), "Sending…");
        assert_eq!(ReceiptOverall::Failed.label(Lang::Vi), "Gửi thất bại");
        assert_eq!(ReceiptOverall::Failed.label(Lang::En), "Failed");
        assert_eq!(ReceiptOverall::Delivered.label(Lang::Vi), "Đã nhận");
        assert_eq!(ReceiptOverall::Delivered.label(Lang::En), "Delivered");
        assert_eq!(ReceiptOverall::Seen.label(Lang::Vi), "Đã xem");
        assert_eq!(ReceiptOverall::Seen.label(Lang::En), "Seen");
    }

    #[test]
    fn chat_search_filter_default_and_roundtrip() {
        let def = ChatSearchFilter::default();
        assert!(def.is_default());

        let blank_sender = ChatSearchFilter {
            sender_uid: Some("   ".into()),
            ..Default::default()
        };
        assert!(blank_sender.is_default());

        let filtered = ChatSearchFilter {
            kind: SearchMediaKindFilter::Photo,
            sender_uid: Some("12345".into()),
            time: SearchTimeFilter::Last7Days,
        };
        assert!(!filtered.is_default());
        let json = serde_json::to_string(&filtered).unwrap();
        assert_eq!(
            serde_json::from_str::<ChatSearchFilter>(&json).unwrap(),
            filtered
        );

        let custom = ChatSearchFilter {
            kind: SearchMediaKindFilter::Link,
            sender_uid: None,
            time: SearchTimeFilter::Custom {
                from_ms: 1_000,
                to_ms: 2_000,
            },
        };
        assert!(!custom.is_default());
        let custom_json = serde_json::to_string(&custom).unwrap();
        assert_eq!(
            serde_json::from_str::<ChatSearchFilter>(&custom_json).unwrap(),
            custom
        );
    }

    #[test]
    fn search_hit_deserializes_legacy_payload_with_defaults() {
        let legacy_json = r#"{
            "thread_id": "t1",
            "msg_id": "m1",
            "cli_id": "c1",
            "sender": "Alice",
            "text": "hello",
            "ts": 1700000000000,
            "mine": false
        }"#;
        let hit: SearchHit = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(hit.thread_id, "t1");
        assert_eq!(hit.msg_id, "m1");
        assert_eq!(hit.cli_id, "c1");
        assert_eq!(hit.sender, "Alice");
        assert_eq!(hit.text, "hello");
        assert_eq!(hit.ts, 1_700_000_000_000);
        assert!(!hit.mine);
        assert!(hit.sender_uid.is_empty());
        assert!(hit.msg_type.is_empty());
        assert!(hit.media_url.is_empty());
        assert!(hit.thumb_url.is_empty());
        assert!(hit.preceding_text.is_empty());
        assert!(hit.preceding_sender.is_empty());
        assert_eq!(hit.preceding_ts, 0);
    }

    #[test]
    fn rich_block_button_deserializes_with_default_payload() {
        let legacy_json = r#"{"Button":{"label":"Confirm","url":"","action":"action.query"}}"#;
        let block: RichBlock = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(
            block,
            RichBlock::Button {
                label: "Confirm".into(),
                url: String::new(),
                action: "action.query".into(),
                payload: String::new(),
            }
        );

        let with_payload = RichBlock::Button {
            label: "Confirm".into(),
            url: String::new(),
            action: "action.query".into(),
            payload: r#"{"id":42}"#.into(),
        };
        let ser = serde_json::to_string(&with_payload).unwrap();
        assert_eq!(
            serde_json::from_str::<RichBlock>(&ser).unwrap(),
            with_payload
        );
    }
}
