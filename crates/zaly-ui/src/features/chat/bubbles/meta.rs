//! Pure message metadata extraction, avatar resolution, responsive bubble sizing, and hover state.

use std::collections::HashMap;
use std::time::Duration;

use gpui::{App, AsyncApp, Background, Hsla, Window, linear_color_stop, linear_gradient};
use zalo_content::text::looks_like_raw_json;
use zalo_content::text::quote::QuoteInfo;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, ReminderDetailState};

use crate::design::format::{fmt_time, initials, local_offset_for, looks_unresolved_uid_name};
use crate::design::json_light::JsonVal;
use crate::design::theme::color_from_rgb;
use crate::design::tokens::{celebration_accent_color, celebration_gradient_stops};

/// Pre-parsed quote helper delegating to [`zalo_content::text::quote::quote_of`].
pub fn quote_of(m: &domain::Message, lang: Lang) -> Option<QuoteInfo> {
    zalo_content::text::quote::quote_of(m, lang)
}

fn num_from_keys(v: &JsonVal, keys: &[&str]) -> i64 {
    for k in keys {
        let n = v.num_field(k);
        if n > 0 {
            return n;
        }
    }
    0
}

/// Voice duration (seconds) read from `duration|length|msgTime|voiceDuration` in `m.raw`.
pub fn voice_duration(m: &domain::Message) -> i64 {
    let t = m.raw.trim_start();
    if !t.starts_with('{') {
        return 0;
    }
    JsonVal::parse(t)
        .map(|v| num_from_keys(&v, &["duration", "length", "msgTime", "voiceDuration"]))
        .unwrap_or(0)
}

pub fn mmss(secs: i64) -> String {
    let s = secs.max(0);
    format!("{}:{:02}", s / 60, s % 60)
}

fn is_trusted_sticker_https_url(u: &str) -> bool {
    let Some(after_scheme) = u.strip_prefix("https://") else {
        return false;
    };
    let authority = after_scheme
        .split(['/', '?', '#', '\\'])
        .next()
        .unwrap_or("");
    if authority.is_empty() || authority.contains('@') || after_scheme.starts_with('/') {
        return false;
    }
    let host = zalo_content::text::links::host_of(u).to_ascii_lowercase();
    host == "zadn.vn"
        || host.ends_with(".zadn.vn")
        || host == "zaloapp.com"
        || host.ends_with(".zaloapp.com")
        || host == "zdn.vn"
        || host.ends_with(".zdn.vn")
}

/// Detect stickers sent as `sticker`/`gif`/`image` attachment without a numeric `sticker` ID.
pub fn sticker_url_hint(att: &domain::Attachment) -> Option<String> {
    if !matches!(att.kind.as_str(), "sticker" | "gif" | "image") {
        return None;
    }
    for cand in [&att.href, &att.url, &att.thumb] {
        let u = cand.trim();
        if u.is_empty() || !is_trusted_sticker_https_url(u) {
            continue;
        }
        if att.kind == "sticker" {
            return Some(u.to_string());
        }
        let low = u.to_ascii_lowercase();
        if low.contains("emoticon") || low.contains("sticker") {
            return Some(u.to_string());
        }
    }
    None
}

pub fn is_groupable_photo_msg(m: &domain::Message) -> bool {
    if !matches!(
        m.kind.as_str(),
        "chat.photo" | "chat.video.msg" | "chat.video"
    ) || m.sticker.is_some()
        || m.rich.is_some()
        || m.hidden
    {
        return false;
    }
    let Some(att) = m.attachment.as_ref() else {
        return false;
    };
    if !matches!(att.kind.as_str(), "image" | "video") {
        return false;
    }
    if sticker_url_hint(att).is_some() {
        return false;
    }
    m.quote.is_none() && quote_of(m, Lang::Vi).is_none()
}

pub fn photo_group_meta_of(raw: &str) -> Option<domain::PhotoGroupMeta> {
    let t = raw.trim();
    if t.is_empty() || !t.starts_with('{') {
        return None;
    }
    let v = JsonVal::parse(t)?;
    let read_str = |obj: &JsonVal, keys: &[&str]| -> Option<String> {
        for k in keys {
            let s = obj.str_field(k);
            let trimmed = s.trim();
            if !trimmed.is_empty() && trimmed != "0" {
                return Some(trimmed.to_string());
            }
        }
        None
    };
    let read_idx = |obj: &JsonVal| -> usize {
        for k in ["id_in_group", "idInGroup"] {
            let n = obj.num_field(k);
            if n > 0 {
                return n as usize;
            }
        }
        0
    };
    let params = v.nested_json("params").unwrap_or(JsonVal::Null);
    let group_id = read_str(&params, &["group_layout_id", "groupLayoutId"])
        .or_else(|| read_str(&v, &["group_layout_id", "groupLayoutId"]))
        .or_else(|| {
            v.nested_json("extMsgProp").and_then(|ext| {
                let ptr = ext.pointer("/groupMediaMsg/groupLayoutId")?;
                let s = match ptr {
                    JsonVal::Str(s) => s.trim().to_string(),
                    JsonVal::Int(n) => n.to_string(),
                    _ => String::new(),
                };
                (!s.is_empty() && s != "0").then_some(s)
            })
        })?;
    let total = read_idx(&params).max(read_idx(&v));
    Some(domain::PhotoGroupMeta { group_id, total })
}

pub fn photo_caption_of_msg(m: &domain::Message) -> String {
    let clean = |s: &str| -> Option<String> {
        let t = s.trim();
        if t.is_empty()
            || looks_like_raw_json(t)
            || matches!(
                t,
                "[Ảnh]" | "[Hình ảnh]" | "[Video]" | "[GIF]" | "[Tin nhắn]"
            )
        {
            None
        } else {
            Some(t.to_string())
        }
    };
    if let Some(att) = m.attachment.as_ref() {
        if let Some(c) = clean(&att.detail) {
            return c;
        }
        if let Some(c) = clean(&att.title) {
            return c;
        }
    }
    if let Some(c) = clean(&m.text) {
        return c;
    }
    String::new()
}

pub fn decor_class_of(raw: &str) -> Option<&'static str> {
    let t = raw.trim_start();
    if !t.starts_with('{') || !t.contains("decorInfo") {
        return None;
    }
    let v = JsonVal::parse(t)?;
    let ext_str = v.pointer("/propertyExt/ext").and_then(JsonVal::as_str)?;
    let ext = JsonVal::parse(ext_str)?;
    let decor = ext.get("decorInfo")?;
    let dtype = decor.num_field("decorType");
    let typo_id = decor.num_field("typoId");
    if dtype <= 0 && typo_id <= 0 {
        return None;
    }
    let variant = ((typo_id.unsigned_abs() + dtype.unsigned_abs()) % 5) as usize;
    Some(match variant {
        0 => "msg-decor deco-0",
        1 => "msg-decor deco-1",
        2 => "msg-decor deco-2",
        3 => "msg-decor deco-3",
        _ => "msg-decor deco-4",
    })
}

fn decor_celebration_kind(cls: &str) -> &'static str {
    if cls.ends_with("deco-0") {
        "birthday"
    } else if cls.ends_with("deco-1") {
        "welcome"
    } else if cls.ends_with("deco-2") {
        "newyear"
    } else if cls.ends_with("deco-3") {
        "anniversary"
    } else {
        "default"
    }
}

pub fn decor_accent_color(cls: &str) -> Hsla {
    celebration_accent_color(decor_celebration_kind(cls))
}

pub fn decor_bubble_background(cls: &str, is_dark: bool) -> Background {
    let alpha = if is_dark { 0.28 } else { 0.16 };
    let (c1, c2) = celebration_gradient_stops(decor_celebration_kind(cls), alpha);
    linear_gradient(
        135.0,
        linear_color_stop(c1, 0.0),
        linear_color_stop(c2, 1.0),
    )
}

/// Parse group poll from `m.raw`.
pub fn poll_of(m: &domain::Message) -> Option<domain::PollInfo> {
    if !m.kind.to_ascii_lowercase().contains("poll") {
        return None;
    }
    let t = m.raw.trim_start();
    if !t.starts_with('{') {
        return None;
    }
    let v = JsonVal::parse(t)?;
    let inner = v.nested_json("params");
    let root = v
        .get("poll_detail")
        .or_else(|| v.get("pollDetail"))
        .or_else(|| v.get("data"))
        .filter(|x| x.is_object())
        .or_else(|| {
            inner.as_ref().filter(|p| {
                p.get("pollId").is_some()
                    || p.get("poll_id").is_some()
                    || p.get("question").is_some()
            })
        })
        .unwrap_or(&v);

    let poll_id = root
        .num_field("poll_id")
        .max(root.num_field("pollId"))
        .max(root.num_field("id"));
    let question = {
        let q = root.str_field("question");
        if !q.trim().is_empty() {
            q
        } else {
            root.str_field("title")
        }
    };
    if poll_id <= 0 && question.trim().is_empty() {
        return None;
    }
    let opts_raw = root
        .get("options")
        .or_else(|| root.get("option_list"))
        .and_then(JsonVal::as_array)
        .unwrap_or(&[]);
    let mut options = Vec::new();
    let mut sum_votes = 0i64;
    for (idx, o) in opts_raw.iter().enumerate() {
        let oid = o
            .num_field("option_id")
            .max(o.num_field("optionId"))
            .max(o.num_field("id"));
        let oid = if oid > 0 { oid } else { (idx + 1) as i64 };
        let content = {
            let c = o.str_field("content");
            if !c.trim().is_empty() {
                c
            } else {
                let tit = o.str_field("title");
                if !tit.trim().is_empty() {
                    tit
                } else {
                    o.as_str().unwrap_or("").to_string()
                }
            }
        };
        if content.trim().is_empty() {
            continue;
        }
        let voters: Vec<String> = o
            .get("voters")
            .and_then(JsonVal::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| {
                        x.as_str()
                            .map(str::to_string)
                            .or_else(|| x.as_i64().map(|n| n.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let votes = o
            .num_field("votes")
            .max(o.num_field("vote_count"))
            .max(voters.len() as i64);
        sum_votes += votes;
        options.push(domain::PollOption {
            id: oid,
            content,
            votes,
            voted: o.bool_field("voted"),
            voters,
        });
    }
    let total_votes = root
        .num_field("total_vote")
        .max(root.num_field("totalVote"))
        .max(sum_votes);
    Some(domain::PollInfo {
        poll_id,
        question,
        options,
        allow_multi: root.bool_field("allow_multi_choices") || root.bool_field("allowMultiChoices"),
        allow_add: root.bool_field("allow_add_new_option") || root.bool_field("allowAddNewOption"),
        is_anonymous: root.bool_field("is_anonymous") || root.bool_field("isAnonymous"),
        closed: root.bool_field("is_closed")
            || root.bool_field("isClosed")
            || root.num_field("status") == 2,
        total_votes,
        expired_time: root
            .num_field("expired_time")
            .max(root.num_field("expiredTime")),
    })
}

pub fn poll_creator_of(raw: &str) -> String {
    let t = raw.trim_start();
    let Some(v) = JsonVal::parse(t) else {
        return String::new();
    };
    let Some(inner) = v.nested_json("params") else {
        return String::new();
    };
    inner.str_field("dName")
}

pub fn sender_avatar_src(
    sender: &str,
    is_group: bool,
    thread_avatar: &str,
    thread_name: &str,
    members: &[domain::GroupMember],
) -> (String, String, String) {
    if is_group {
        let name = sender.trim();
        if let Some(mm) = members.iter().find(|mm| {
            !name.is_empty() && mm.name.eq_ignore_ascii_case(name) && !mm.avatar.is_empty()
        }) {
            return (mm.avatar.clone(), name.to_string(), initials(name));
        }
        (String::new(), name.to_string(), initials(name))
    } else {
        let tn = thread_name.trim();
        let name = if !tn.is_empty() && !tn.starts_with("Người dùng ") {
            tn
        } else {
            sender.trim()
        };
        (thread_avatar.to_string(), name.to_string(), initials(name))
    }
}

/// Resolve an explicit contact alias for `uid` when present and non-unresolved.
pub fn prefer_alias_for_uid(uid: &str, aliases: &HashMap<String, String>) -> Option<String> {
    let key = uid.trim();
    if key.is_empty() || key == "0" {
        return None;
    }
    aliases
        .get(key)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !looks_unresolved_uid_name(s, key))
        .map(str::to_string)
}

/// Resolve group sender `(name, avatar, authoritative_name)` with strict priority:
/// `SocialStore.aliases` > 1-1 `Thread.name` > `FriendItem.name` > raw `sender`.
pub fn resolve_group_sender_from_sources(
    uid: &str,
    raw_sender: &str,
    aliases: &HashMap<String, String>,
    thread: Option<&domain::Thread>,
    friend: Option<&domain::FriendItem>,
) -> (String, String, bool) {
    let mut name = raw_sender.trim().to_string();
    let mut avatar = String::new();
    let mut authoritative_name = false;
    if uid.is_empty() || uid == "0" {
        return (name, avatar, authoritative_name);
    }
    if let Some(alias) = prefer_alias_for_uid(uid, aliases) {
        name = alias;
        authoritative_name = true;
    }
    if let Some(th) = thread {
        if !th.avatar.trim().is_empty() && !th.avatar.ends_with("/default") {
            avatar = th.avatar.trim().to_string();
        }
        let tn = th.name.trim();
        if !authoritative_name
            && !tn.is_empty()
            && !looks_unresolved_uid_name(tn, uid)
            && !tn.starts_with("Người dùng ")
        {
            name = tn.to_string();
            authoritative_name = true;
        }
    }
    if (!authoritative_name || avatar.is_empty())
        && let Some(f) = friend
    {
        if avatar.is_empty() && !f.avatar.trim().is_empty() && !f.avatar.ends_with("/default") {
            avatar = f.avatar.trim().to_string();
        }
        let fnm = f.name.trim();
        if !authoritative_name && !fnm.is_empty() && !looks_unresolved_uid_name(fnm, uid) {
            name = fnm.to_string();
            authoritative_name = true;
        }
    }
    (name, avatar, authoritative_name)
}

pub fn sender_avatar_for_msg(
    reg: &AppRegistry,
    msg: &domain::Message,
    is_group: bool,
    thread_avatar: &str,
    thread_name: &str,
    member_index: &domain::GroupMemberIndex,
    cx: &App,
) -> (String, String, String) {
    if !is_group {
        let alias_name = if !msg.mine {
            prefer_alias_for_uid(&msg.sender_uid, &reg.social.read(cx).aliases)
        } else {
            None
        };
        let (av, name, ini) =
            sender_avatar_src(&msg.sender, false, thread_avatar, thread_name, &[]);
        if let Some(anm) = alias_name {
            return (av, anm.clone(), initials(&anm));
        }
        return (av, name, ini);
    }
    let uid = msg.sender_uid.trim();
    let valid_uid = !uid.is_empty() && uid != "0";
    let (mut name, mut avatar, mut authoritative_name) = if valid_uid {
        let soc = reg.social.read(cx);
        let conv = reg.conversation.read(cx);
        let th = conv
            .threads
            .iter()
            .find(|t| !t.group && !t.cloud && t.id == uid);
        let fr = soc.friends.iter().find(|f| f.uid == uid);
        resolve_group_sender_from_sources(uid, &msg.sender, &soc.aliases, th, fr)
    } else {
        (msg.sender.trim().to_string(), String::new(), false)
    };

    if let Some(mm) = member_index.resolve(uid, &name) {
        if avatar.is_empty() && !mm.avatar.trim().is_empty() && !mm.avatar.ends_with("/default") {
            avatar = mm.avatar.trim().to_string();
        }
        let mnm = mm.name.trim();
        if !authoritative_name
            && !mnm.is_empty()
            && (!valid_uid || !looks_unresolved_uid_name(mnm, uid))
        {
            name = mnm.to_string();
            authoritative_name = true;
        }
    }

    if valid_uid
        && (avatar.is_empty()
            || !authoritative_name
            || name.is_empty()
            || looks_unresolved_uid_name(&name, uid))
        && let Some(u) = reg.cached_user_mini(uid)
    {
        if avatar.is_empty() && !u.avatar.trim().is_empty() && !u.avatar.ends_with("/default") {
            avatar = u.avatar.trim().to_string();
        }
        let unm = u.name.trim();
        if (name.is_empty() || looks_unresolved_uid_name(&name, uid)) && !unm.is_empty() {
            name = unm.to_string();
        }
    }
    let ini = initials(&name);
    (avatar, name, ini)
}

pub struct SenderCardResolveProps<'a> {
    pub msg: &'a domain::Message,
    pub is_group: bool,
    pub resolved_name: &'a str,
    pub resolved_avatar: &'a str,
    pub thread_avatar: &'a str,
    pub group_creator_id: &'a str,
    pub member_index: &'a domain::GroupMemberIndex,
}

pub fn resolve_sender_person_for_card(
    reg: &AppRegistry,
    props: SenderCardResolveProps<'_>,
    cx: &App,
) -> Option<domain::GroupMember> {
    if props.is_group {
        let suid = props.msg.sender_uid.trim();
        props
            .member_index
            .resolve(suid, props.resolved_name)
            .cloned()
            .or_else(|| {
                (!suid.is_empty() && suid != "0").then(|| {
                    let (m_name, m_av) = if let Some(u) = reg.cached_user_mini(suid) {
                        (
                            if !props.resolved_name.trim().is_empty()
                                && !looks_unresolved_uid_name(props.resolved_name, suid)
                            {
                                props.resolved_name.to_string()
                            } else {
                                u.name
                            },
                            if !props.resolved_avatar.is_empty() {
                                props.resolved_avatar.to_string()
                            } else {
                                u.avatar
                            },
                        )
                    } else {
                        (
                            props.resolved_name.to_string(),
                            props.resolved_avatar.to_string(),
                        )
                    };
                    domain::GroupMember {
                        uid: suid.to_string(),
                        name: m_name,
                        avatar: m_av,
                        admin: !props.group_creator_id.is_empty() && suid == props.group_creator_id,
                        ..Default::default()
                    }
                })
            })
    } else {
        reg.conversation
            .read(cx)
            .active
            .clone()
            .map(|tid| domain::GroupMember {
                uid: tid,
                name: props.resolved_name.to_string(),
                avatar: props.thread_avatar.to_string(),
                ..Default::default()
            })
    }
}

pub fn recalled_orig_text(m: &domain::Message, lang: Lang) -> Option<String> {
    if m.raw.trim().is_empty() {
        return None;
    }
    let v = JsonVal::parse(m.raw.trim())?;
    let orig_text = v.str_field("orig_text");
    let ot_trim = orig_text.trim();
    if !ot_trim.is_empty() && ot_trim != "Tin nhắn đã được thu hồi" {
        if zalo_content::text::is_e2ee_ciphertext(ot_trim) {
            return Some(zalo_content::text::e2ee_preview_label(lang).to_string());
        }
        return Some(ot_trim.to_string());
    }
    let direct_txt = v.str_field("text");
    if !direct_txt.trim().is_empty() && direct_txt.trim() != "Tin nhắn đã được thu hồi" {
        if zalo_content::text::is_e2ee_ciphertext(direct_txt.trim()) {
            return Some(zalo_content::text::e2ee_preview_label(lang).to_string());
        }
        return Some(direct_txt.trim().to_string());
    }
    let direct_title = v.str_field("title");
    if !direct_title.trim().is_empty() {
        return Some(direct_title.trim().to_string());
    }
    let orig_type = v.str_field("orig_type");
    if let Some(cv) = v.nested_json("orig_content") {
        let tit = cv.str_field("title");
        if !tit.trim().is_empty() {
            return Some(tit.trim().to_string());
        }
        let desc = cv.str_field("description");
        if !desc.trim().is_empty() {
            return Some(desc.trim().to_string());
        }
    }
    match orig_type.as_str() {
        "chat.photo" => Some(t(lang, "[Ảnh đã thu hồi]", "[Recalled photo]").to_string()),
        "chat.video.msg" => Some(t(lang, "[Video đã thu hồi]", "[Recalled video]").to_string()),
        "chat.voice" => Some(
            t(
                lang,
                "[Tin nhắn thoại đã thu hồi]",
                "[Recalled voice message]",
            )
            .to_string(),
        ),
        "chat.sticker" => Some(t(lang, "[Sticker đã thu hồi]", "[Recalled sticker]").to_string()),
        "share.file" | "chat.file" => {
            Some(t(lang, "[Tệp đính kèm đã thu hồi]", "[Recalled attachment]").to_string())
        }
        _ => None,
    }
}

pub fn reminder_of(
    m: &domain::Message,
    lang: Lang,
    cx: Option<&App>,
) -> Option<ReminderDetailState> {
    let raw = m.raw.trim();
    let v = JsonVal::parse(raw);
    let title_raw = v.as_ref().map(|o| o.str_field("title")).unwrap_or_default();
    let desc_raw = v
        .as_ref()
        .map(|o| o.str_field("description"))
        .unwrap_or_default();
    let href_raw = v.as_ref().map(|o| o.str_field("href")).unwrap_or_default();
    let is_rem_ecard = m.kind == "chat.ecard"
        && (href_raw.contains("reminder")
            || title_raw.contains('⏰')
            || title_raw.to_lowercase().contains("nhắc hẹn")
            || m.text.to_lowercase().contains("nhắc hẹn"));
    let is_rem_webcontent = m.kind == "chat.webcontent"
        && (raw.contains("templateId=11366") || raw.contains("templateId=10709"));
    if !is_rem_ecard && !is_rem_webcontent {
        return None;
    }

    let offset = local_offset_for(cx);

    if is_rem_webcontent {
        let params = v
            .as_ref()
            .and_then(|o| o.nested_json("params"))
            .unwrap_or(JsonVal::Null);
        let hls = params
            .pointer("/customMsg/highLightsV2")
            .and_then(JsonVal::as_array)
            .unwrap_or(&[]);
        let is_new = raw.contains("templateId=11366");
        let creator_hl = if is_new {
            hls.first()
                .map(|h| h.str_field("dpn"))
                .unwrap_or_default()
                .trim()
                .to_string()
        } else {
            String::new()
        };
        let title_from_hl = hls
            .iter()
            .find(|h| {
                let uid = h.get("uid").and_then(JsonVal::as_i64).unwrap_or(-1);
                let ty = h.get("type").and_then(JsonVal::as_i64).unwrap_or(-1);
                uid == 0 && ty == 0
            })
            .map(|h| h.str_field("dpn"))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let text_trim = m.text.trim();
        let (title, due_text) = if let Some(t_hl) = title_from_hl {
            let due = text_trim
                .split_once('–')
                .or_else(|| text_trim.split_once(" - "))
                .map(|(_, d)| d.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| fmt_time(m.ts, offset));
            (t_hl, due)
        } else if let Some((l, r)) = text_trim.split_once('–') {
            (
                l.trim().trim_start_matches("Nhắc hẹn:").trim().to_string(),
                r.trim().to_string(),
            )
        } else {
            (text_trim.to_string(), fmt_time(m.ts, offset))
        };
        let repeat_label = if is_new && !creator_hl.is_empty() {
            if lang.is_en() {
                format!("{creator_hl} created a reminder")
            } else {
                format!("{creator_hl} đã tạo nhắc hẹn")
            }
        } else {
            t(lang, "Nhắc hẹn", "Reminder").to_string()
        };
        let creator = if !creator_hl.is_empty() {
            creator_hl
        } else if m.mine {
            t(lang, "Bạn", "You").to_string()
        } else if !m.sender.trim().is_empty() {
            m.sender.trim().to_string()
        } else {
            t(lang, "Thành viên", "Member").to_string()
        };
        return Some(ReminderDetailState {
            id: m.id.clone(),
            title,
            creator,
            created_ts: m.ts,
            due_text,
            due_ts: m.ts,
            repeat_label,
        });
    }

    let clean_title = title_raw.trim().trim_start_matches('⏰').trim().to_string();
    let title = if !clean_title.is_empty() {
        clean_title
    } else {
        m.text.trim().to_string()
    };
    let due_text = if !desc_raw.trim().is_empty() {
        desc_raw.trim().to_string()
    } else if m.text.trim() != title {
        m.text.trim().to_string()
    } else {
        fmt_time(m.ts, offset)
    };
    let repeat_label = v
        .as_ref()
        .and_then(|o| o.get("repeat"))
        .and_then(JsonVal::as_i64)
        .map(|r| match r {
            1 => t(lang, "Nhắc theo ngày", "Daily"),
            2 => t(lang, "Nhắc theo tuần", "Weekly"),
            3 => t(lang, "Nhắc theo tháng", "Monthly"),
            _ => t(lang, "Không lặp lại", "Does not repeat"),
        })
        .unwrap_or(t(lang, "Không lặp lại", "Does not repeat"))
        .to_string();
    let creator = if m.mine {
        t(lang, "Bạn", "You").to_string()
    } else if !m.sender.trim().is_empty() {
        m.sender.trim().to_string()
    } else {
        t(lang, "Thành viên", "Member").to_string()
    };
    Some(ReminderDetailState {
        id: m.id.clone(),
        title,
        creator,
        created_ts: m.ts,
        due_text,
        due_ts: m.ts,
        repeat_label,
    })
}

pub fn system_highlights(raw: &str) -> Vec<(String, u8, String)> {
    let Some(v) = JsonVal::parse(raw.trim()) else {
        return Vec::new();
    };
    let Some(params) = v.nested_json("params") else {
        return Vec::new();
    };
    let arr = params
        .get("highLightsV2")
        .or_else(|| params.pointer("/customMsg/highLightsV2"))
        .and_then(JsonVal::as_array)
        .unwrap_or(&[]);
    let mut out = Vec::new();
    for h in arr {
        let name = h.str_field("dpn");
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let ty = h.num_field("type").max(0) as u8;
        let uid = h.str_field("uid");
        out.push((name.to_string(), ty, uid));
    }
    out
}

pub fn kind_fallback_text(kind: &str, lang: Lang) -> String {
    match kind {
        "chat.ecard" => t(lang, "Lời chào", "Greeting").to_string(),
        "chat.webcontent" | "chat.webcontent.v2" | "webchat" => {
            t(lang, "Thẻ nội dung", "Content card").to_string()
        }
        "chat.list.action" | "msginfo.actionlist" => {
            t(lang, "Cập nhật hội thoại", "Conversation update").to_string()
        }
        other => format!("[{other}]"),
    }
}

pub fn parse_hex_color(s: &str) -> Option<Hsla> {
    zalo_content::color::parse_hex_rgb(s).map(color_from_rgb)
}

pub fn extract_card_bg_color(bg: &str) -> Option<Hsla> {
    zalo_content::color::extract_first_hex_rgb(bg).map(color_from_rgb)
}

pub fn extract_card_bg_gradient(bg: &str) -> Option<Background> {
    let stops = zalo_content::color::extract_linear_gradient_rgb_stops(bg)?;
    if stops.len() < 2 {
        return None;
    }
    Some(linear_gradient(
        135.0,
        linear_color_stop(color_from_rgb(stops[0]), 0.0),
        linear_color_stop(color_from_rgb(*stops.last().unwrap_or(&stops[0])), 1.0),
    ))
}

pub fn chat_pane_width(window: &Window, cx: &App) -> f32 {
    let vp_w = f32::from(window.viewport_size().width);
    let reg = AppRegistry::get(cx);
    let vw = if vp_w > 100.0 {
        vp_w
    } else {
        reg.overlay.read(cx).viewport.0 as f32
    };
    let rail_w = 64.0f32;
    let side_w = if vw < 900.0 {
        0.0
    } else if vw < 1060.0 {
        286.0
    } else {
        320.0
    };
    let show_info = reg.info.read(cx).show_info;
    let not_contacts = reg.overlay.read(cx).rail_tab != zaly_state::MainTab::Contacts;
    let has_active = reg.conversation.read(cx).active.is_some();
    let info_w = if show_info && not_contacts && has_active && vw >= 1160.0 {
        300.0
    } else {
        0.0
    };
    (vw - rail_w - side_w - info_w).max(260.0)
}

pub fn responsive_bubble_max_w(chat_w: f32, mine: bool) -> f32 {
    if chat_w < 560.0 {
        let reserve = if mine { 128.0 } else { 166.0 };
        (chat_w - reserve).clamp(168.0, 540.0)
    } else if chat_w < 740.0 {
        let reserve = if mine { 156.0 } else { 194.0 };
        (chat_w - reserve).clamp(220.0, 540.0)
    } else {
        540.0
    }
}

pub fn set_msg_hover(msg_idx: usize, hovered: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if hovered {
        reg.overlay.update(cx, |o, cx| {
            if o.lightbox.is_some() {
                if o.hovered_msg_idx.take().is_some() {
                    cx.notify();
                }
                return;
            }
            o.hovered_msg_gen = o.hovered_msg_gen.wrapping_add(1);
            if o.hovered_msg_idx != Some(msg_idx) {
                o.hovered_msg_idx = Some(msg_idx);
                cx.notify();
            }
        });
    } else {
        let generation = reg.overlay.update(cx, |o, _| {
            o.hovered_msg_gen = o.hovered_msg_gen.wrapping_add(1);
            o.hovered_msg_gen
        });
        cx.spawn(async move |cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            cx.update(|cx| {
                reg.overlay.update(cx, |o, cx| {
                    if o.hovered_msg_gen == generation && o.hovered_msg_idx == Some(msg_idx) {
                        o.hovered_msg_idx = None;
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }
}
