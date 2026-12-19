//! Conversation Info panel, Person/Group profile cards, shared archive, and group board.

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, App, Div, div, linear_color_stop, linear_gradient, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::AppRegistry;
pub use zaly_state::stores::types::photo_is_video;

use crate::design::format::{looks_unresolved_uid_name, presence_text};
use crate::design::theme::Palette;

pub mod archive;
pub mod board;
mod board_extras;
pub mod group_card;
mod group_card_views;
pub mod panel;
mod panel_sections;
pub mod person_card;
mod person_card_sections;

pub use group_card::render_group_card;
pub use panel::{InfoPanelView, render_info_panel};
pub use person_card::render_person_card;

/// Profile kind: governs available sections and actions (e.g., no calls for OA, member list for groups).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProfileKind {
    User,
    Group,
    Oa,
}

impl ProfileKind {
    pub fn of_thread(t: &domain::Thread) -> Self {
        if t.oa {
            Self::Oa
        } else if t.group {
            Self::Group
        } else {
            Self::User
        }
    }
}

/// Single row in the panel's message history preview.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HistoryItem {
    pub label: String,
    pub who: String,
    pub ts: i64,
    pub idx: usize,
}

/// Link extracted from message text (Zalo-style link preview).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LinkItem {
    pub url: String,
    pub label: String,
}

/// Subtitle below name: 1-1 presence, `"N members"` for groups, or OA badge.
pub fn identity_sub(thread: &domain::Thread, group_total: i64, lang: Lang) -> String {
    match ProfileKind::of_thread(thread) {
        ProfileKind::Oa => t(lang, "Tài khoản Zalo OA", "Zalo Official Account").to_string(),
        ProfileKind::Group => {
            if group_total > 0 {
                format!("{group_total} {}", t(lang, "thành viên", "members"))
            } else {
                t(lang, "Nhóm", "Group").to_string()
            }
        }
        ProfileKind::User => {
            let presence = presence_text(&thread.presence, lang);
            if !presence.is_empty() {
                presence.to_string()
            } else if thread.presence.starts_with("Truy cập")
                || thread.presence.starts_with("Active ")
                || thread.presence.starts_with("Last seen ")
            {
                thread.presence.clone()
            } else {
                t(lang, "Tài khoản Zalo", "Zalo Account").to_string()
            }
        }
    }
}

/// Message preview text: raw text, otherwise inferred from attachment/sticker.
pub fn message_preview(m: &domain::Message, lang: Lang) -> String {
    if zalo_content::text::is_e2ee_message(&m.kind, &m.text, &m.raw) {
        return zalo_content::text::e2ee_preview_label(lang).to_string();
    }
    let text = m.text.trim();
    if !text.is_empty() {
        return text.to_string();
    }
    if m.sticker.is_some() {
        return "[Sticker]".to_string();
    }
    match m.attachment.as_ref() {
        Some(a) => match a.kind.as_str() {
            "image" | "gif" => t(lang, "[Ảnh]", "[Photo]").to_string(),
            "video" => "[Video]".to_string(),
            "file" => t(lang, "[Tệp]", "[File]").to_string(),
            "voice" => t(lang, "[Tin nhắn thoại]", "[Voice message]").to_string(),
            "location" => t(lang, "[Vị trí]", "[Location]").to_string(),
            _ => t(lang, "[Tin nhắn]", "[Message]").to_string(),
        },
        None => t(lang, "[Tin nhắn]", "[Message]").to_string(),
    }
}

/// Latest N messages (preserving oldest -> newest order, original `idx` offset) for the history panel.
pub fn history_items(
    messages: &[domain::Message],
    limit: usize,
    is_group: bool,
    lang: Lang,
) -> Vec<HistoryItem> {
    let start = messages.len().saturating_sub(limit);
    messages
        .iter()
        .enumerate()
        .skip(start)
        .map(|(idx, m)| {
            let who = if m.mine {
                t(lang, "Bạn", "You").to_string()
            } else if is_group {
                if m.sender.is_empty() {
                    "?".to_string()
                } else {
                    m.sender.clone()
                }
            } else {
                String::new()
            };
            HistoryItem {
                label: message_preview(m, lang),
                who,
                ts: m.ts,
                idx,
            }
        })
        .collect()
}

/// Filter out internal / Zalo system URLs from the sidebar Links archive.
pub fn is_user_shared_link(url: &str) -> bool {
    let u = url.trim();
    if !(u.starts_with("http://") || u.starts_with("https://")) {
        return false;
    }
    let low = u.to_ascii_lowercase();
    let after_scheme = low
        .strip_prefix("https://")
        .or_else(|| low.strip_prefix("http://"))
        .unwrap_or(&low);
    let (host_port, path) = match after_scheme.find('/') {
        Some(i) => (&after_scheme[..i], &after_scheme[i..]),
        None => (after_scheme, ""),
    };
    let host = host_port
        .split(':')
        .next()
        .unwrap_or(host_port)
        .trim_start_matches("www.");

    let blocked_host_prefix = [
        "zgif",
        "res-zalo.",
        "zinst",
        "qr-talk.",
        "photo-stal",
        "file-stal",
        "f-stal",
        "zalo-api.",
        "s120-ava-talk",
        "s240-ava-talk",
        "ava-grp-talk",
        "broadcast.api.zaloapp.com",
    ];
    if blocked_host_prefix.iter().any(|p| host.starts_with(p)) {
        return false;
    }
    if host.ends_with(".dlfl.vn") || host == "dlfl.vn" {
        return false;
    }
    if host == "zaloapp.com" && (path.is_empty() || path == "/") {
        return false;
    }
    let path_clean = path.split('?').next().unwrap_or(path);
    !((host.ends_with(".zdn.vn") || host.ends_with(".zadn.vn"))
        && (path_clean.ends_with(".gif")
            || path_clean.ends_with(".png")
            || path_clean.ends_with(".jpg")
            || path_clean.ends_with(".jpeg")
            || path_clean.ends_with(".webp")
            || path_clean.ends_with(".js")
            || path_clean.ends_with(".css")))
}

/// Extract http(s) URLs from message text newest -> oldest, deduplicated, capped at `cap`.
pub fn extract_links(messages: &[domain::Message], cap: usize) -> Vec<LinkItem> {
    if cap == 0 {
        return Vec::new();
    }
    let mut out: Vec<LinkItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for m in messages.iter().rev() {
        if out.len() >= cap {
            break;
        }
        if matches!(
            m.kind.as_str(),
            "chat.gif"
                | "chat.ecard"
                | "chat.doodle"
                | "chat.sticker"
                | "chat.photo"
                | "chat.video.msg"
                | "share.file"
        ) {
            continue;
        }
        for url in urls_in(&m.text) {
            if !is_user_shared_link(&url) {
                continue;
            }
            if !seen.insert(url.clone()) {
                continue;
            }
            out.push(LinkItem {
                label: link_label(&url),
                url,
            });
            if out.len() >= cap {
                break;
            }
        }
    }
    out
}

const MAX_URLS_PER_MSG: usize = 32;

/// All http(s) URLs in a string (UTF-8 safe, linear `O(N)` scan, capped at `MAX_URLS_PER_MSG`).
pub fn urls_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for part in zalo_content::text::links::split_urls(text) {
        if let zalo_content::text::links::TextLinkPart::Url(raw_url) = part {
            let mut url = raw_url.to_string();
            while url.ends_with('.') || url.ends_with(',') || url.ends_with(';') {
                url.pop();
            }
            let scheme_len = if url.starts_with("https://") { 8 } else { 7 };
            let body = url.get(scheme_len..).unwrap_or("");
            if body.is_empty() || body.chars().all(|c| c == '/') {
                continue;
            }
            if seen.insert(url.clone()) {
                out.push(url);
                if out.len() >= MAX_URLS_PER_MSG {
                    break;
                }
            }
        }
    }
    out
}

/// Compact link label: destination host (userinfo stripped) + path truncated to 32 chars.
pub fn link_label(url: &str) -> String {
    let host = zalo_content::text::links::host_of(url);
    let trimmed = url.trim();
    let no_scheme = if trimmed
        .as_bytes()
        .get(..8)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"https://"))
    {
        &trimmed[8..]
    } else if trimmed
        .as_bytes()
        .get(..7)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"http://"))
    {
        &trimmed[7..]
    } else {
        trimmed
    };
    let path = no_scheme
        .find(['/', '?', '#', '\\'])
        .map(|i| &no_scheme[i..])
        .unwrap_or("")
        .trim_end_matches('/');
    if host.is_empty() {
        return trimmed.chars().take(48).collect();
    }
    if path.is_empty() {
        host
    } else {
        let mut shown: String = path.chars().take(32).collect();
        if path.chars().count() > 32 {
            shown.push('…');
        }
        format!("{host}{shown}")
    }
}

/// Images for panel grid: only items with a real image (url/thumb), deduplicated by URL.
pub fn media_grid(media: &domain::Media, cap: usize) -> Vec<domain::MediaPhoto> {
    if cap == 0 {
        return Vec::new();
    }
    let mut out: Vec<domain::MediaPhoto> = Vec::new();
    for p in &media.photos {
        let src = if p.thumb.is_empty() {
            p.url.clone()
        } else {
            p.thumb.clone()
        };
        if src.is_empty() || out.iter().any(|x| x.thumb == src || x.url == p.url) {
            continue;
        }
        out.push(p.clone());
        if out.len() >= cap {
            break;
        }
    }
    out
}

/// Person card subtitle: self -> "This is you", admin -> "Group admin", others -> "Member".
pub fn person_sub(uid: &str, admin: bool, me_uid: &str, lang: Lang) -> String {
    if !me_uid.is_empty() && uid == me_uid {
        t(lang, "Đây là bạn", "This is you").to_string()
    } else if admin {
        t(lang, "Quản trị nhóm", "Group admin").to_string()
    } else {
        t(lang, "Thành viên", "Member").to_string()
    }
}

pub(super) fn current_uid(cx: &App) -> String {
    AppRegistry::get(cx)
        .session
        .read(cx)
        .effective_uid()
        .to_string()
}

pub(super) fn group_roles(me_uid: &str, group: &domain::GroupInfo) -> (bool, bool) {
    if me_uid.is_empty() {
        return (false, false);
    }
    let is_leader = !group.creator_id.is_empty() && group.creator_id == me_uid;
    let is_admin = is_leader
        || group.admin_ids.iter().any(|a| a == me_uid)
        || group.members.iter().any(|m| m.uid == me_uid && m.admin);
    (is_leader, is_admin)
}

pub(super) fn same_group_id(a: &str, b: &str) -> bool {
    let na = a.trim().strip_prefix("group/").unwrap_or(a.trim());
    let nb = b.trim().strip_prefix("group/").unwrap_or(b.trim());
    !na.is_empty() && na == nb
}

pub(super) fn sorted_members(
    reg: &AppRegistry,
    group: &domain::GroupInfo,
) -> Vec<domain::GroupMember> {
    let mut seen = HashSet::new();
    let mut list: Vec<domain::GroupMember> = group
        .members
        .iter()
        .filter(|m| {
            let uid = m.uid.trim();
            (!uid.is_empty() && uid != "0" && seen.insert(uid.to_string()))
                || (uid.is_empty() && !m.name.trim().is_empty())
        })
        .map(|m| {
            let mut gm = m.clone();
            if (looks_unresolved_uid_name(&gm.name, &gm.uid) || gm.avatar.is_empty())
                && let Some(mini) = reg.cached_user_mini(&gm.uid).or_else(|| {
                    (!gm.global.is_empty())
                        .then(|| reg.cached_user_mini(&gm.global))
                        .flatten()
                })
            {
                if looks_unresolved_uid_name(&gm.name, &gm.uid) && !mini.name.is_empty() {
                    gm.name = mini.name;
                }
                if gm.avatar.is_empty() && !mini.avatar.is_empty() {
                    gm.avatar = mini.avatar;
                }
            }
            gm
        })
        .collect();
    list.sort_by(|a, b| {
        let rank = |m: &domain::GroupMember| -> u8 {
            if !group.creator_id.is_empty() && m.uid == group.creator_id {
                0
            } else if m.admin || group.admin_ids.iter().any(|id| id == &m.uid) {
                1
            } else if looks_unresolved_uid_name(&m.name, &m.uid) {
                3
            } else {
                2
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name))
    });
    list
}

pub(super) fn photo_hint(kind: &str) -> &'static str {
    let low = kind.to_ascii_lowercase();
    if low == "video" || low == "chat.video.msg" || low == "chat.video" || low.contains("video") {
        "video"
    } else if low == "gif" || low == "chat.gif" {
        "gif"
    } else {
        "image"
    }
}

pub(super) fn is_video_media(kind: &str, url: &str, href: &str, ms_video: bool) -> bool {
    if ms_video || photo_hint(kind) == "video" {
        return true;
    }
    let check = |s: &str| {
        let base = s.split('?').next().unwrap_or(s).to_ascii_lowercase();
        base.ends_with(".mp4")
            || base.ends_with(".mov")
            || base.ends_with(".webm")
            || base.ends_with(".mkv")
            || base.ends_with(".m4v")
    };
    check(url) || check(href)
}

/// Bottom gradient scrim over cover photos so the avatar overlaps cleanly into the card body.
pub(super) fn render_cover_scrim(pal: Palette) -> AnyElement {
    let mid_clear = gpui::transparent_black();
    div()
        .absolute()
        .top(gpui::relative(0.48))
        .left_0()
        .right_0()
        .bottom_0()
        .bg(linear_gradient(
            180.0,
            linear_color_stop(mid_clear, 0.0),
            linear_color_stop(pal.sheet_bg(), 1.0),
        ))
        .into_any_element()
}

/// Soft gradient backdrop when no cover photo is set (or for Group cards).
pub(super) fn render_clean_header_gradient(pal: Palette, h_px: f32) -> Div {
    let top_col = pal.card_banner_bg();
    div()
        .relative()
        .w_full()
        .h(px(h_px))
        .flex_shrink_0()
        .rounded_t(px(13.0))
        .overflow_hidden()
        .bg(linear_gradient(
            180.0,
            linear_color_stop(top_col, 0.0),
            linear_color_stop(pal.sheet_bg(), 1.0),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(text: &str, mine: bool, sender: &str, ts: i64) -> domain::Message {
        domain::Message {
            text: text.to_string(),
            mine,
            sender: sender.to_string(),
            ts,
            ..Default::default()
        }
    }

    fn thread(group: bool, oa: bool, presence: &str, id: &str) -> domain::Thread {
        domain::Thread {
            group,
            oa,
            presence: presence.to_string(),
            id: id.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn identity_subtitle_matches_thread_kind() {
        assert_eq!(
            identity_sub(&thread(false, false, "1", "999"), 0, Lang::Vi),
            "Đang hoạt động"
        );
        assert_eq!(
            identity_sub(&thread(false, false, "", "999"), 0, Lang::Vi),
            "Tài khoản Zalo"
        );
        assert_eq!(
            identity_sub(&thread(true, false, "", "g1"), 5, Lang::Vi),
            "5 thành viên"
        );
        assert_eq!(
            identity_sub(&thread(true, false, "", "g1"), 0, Lang::Vi),
            "Nhóm"
        );
        assert_eq!(
            identity_sub(&thread(false, true, "1", "oa"), 0, Lang::Vi),
            "Tài khoản Zalo OA"
        );
    }

    #[test]
    fn links_extracted_from_text_deduped_newest_first() {
        let messages = vec![
            msg("xem https://zalo.me/blog/chao-moi-nguoi nhé", false, "", 1),
            msg(
                "https://zalo.me/blog/chao-moi-nguoi và https://zdn.vn/a",
                false,
                "",
                2,
            ),
            msg("không có link", false, "", 3),
        ];
        let links = extract_links(&messages, 10);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].url, "https://zalo.me/blog/chao-moi-nguoi");
        assert_eq!(links[1].url, "https://zdn.vn/a");
        assert_eq!(links[0].label, "zalo.me/blog/chao-moi-nguoi");
    }

    #[test]
    fn video_badge_and_person_subtitle() {
        assert!(photo_is_video("chat.video.msg"));
        assert!(!photo_is_video("chat.photo"));
        assert!(!photo_is_video(""));
        assert_eq!(person_sub("u1", true, "u1", Lang::Vi), "Đây là bạn");
        assert_eq!(person_sub("u2", true, "u1", Lang::Vi), "Quản trị nhóm");
        assert_eq!(person_sub("u3", false, "u1", Lang::Vi), "Thành viên");
    }

    #[test]
    fn urls_in_is_linear_and_link_label_strips_userinfo() {
        let repeated = "https://example.com/".to_string() + &"http://".repeat(4000);
        let urls = urls_in(&repeated);
        assert_eq!(urls.len(), 1);
        assert_eq!(
            link_label("https://zalo.me.verify@attacker.example:8443/login?x=1"),
            "attacker.example/login?x=1"
        );
        // Non-ASCII strings whose byte index 7 or 8 falls inside a multi-byte UTF-8 char
        // must never panic.
        assert_eq!(link_label("ảnh đẹp quá trời"), "ảnh đẹp quá trời");
        assert_eq!(
            link_label("đây là nội dung tiếng Việt"),
            "đây là nội dung tiếng việt"
        );
    }
}
