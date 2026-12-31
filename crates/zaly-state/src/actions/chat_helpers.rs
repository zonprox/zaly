//! Pure chat, message deduplication, media grouping, and lightbox gallery helpers.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use time::{OffsetDateTime, UtcOffset};
use zalo_domain::model as domain;

use crate::stores::chat::MSG_WINDOW_MAX;
use crate::stores::types::{LightboxItem, LightboxState, MediaRotation, is_video_media_url};

pub use super::chat_draft::{sync_summary, to_zalo_wire_emoticons};

const MEDIA_ROT_FILENAME: &str = "media_rotations.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaMenu {
    pub items: Vec<LightboxItem>,
    pub clicked: usize,
    pub url: String,
    pub file_name: String,
    pub is_video: bool,
}

#[inline]
pub fn msg_key(m: &domain::Message) -> String {
    if !m.id.is_empty() {
        m.id.clone()
    } else {
        m.cli_id.clone()
    }
}

#[inline]
pub fn msg_is_recalled(m: &domain::Message) -> bool {
    m.kind == "chat.undo" || m.kind == "recall"
}

#[inline]
pub fn msg_url(m: &domain::Message) -> &str {
    m.attachment.as_ref().map(|a| a.url.as_str()).unwrap_or("")
}

#[inline]
pub fn msg_thumb(m: &domain::Message) -> &str {
    m.attachment
        .as_ref()
        .map(|a| a.thumb.as_str())
        .unwrap_or("")
}

#[inline]
pub fn msg_title(m: &domain::Message) -> &str {
    m.attachment
        .as_ref()
        .map(|a| a.title.as_str())
        .unwrap_or("")
}

/// Score message payload completeness so duplicates keep the richer copy.
pub fn msg_richness(m: &domain::Message) -> u8 {
    let mut score = 0u8;
    if !m.id.is_empty() {
        score += 2;
    }
    if !m.cli_id.is_empty() {
        score += 1;
    }
    if let Some(att) = &m.attachment {
        if !att.url.is_empty() {
            score += 3;
        }
        if !att.href.is_empty() {
            score += 2;
        }
        if !att.thumb.is_empty() {
            score += 2;
        }
        if !att.title.is_empty() {
            score += 2;
        }
    }
    if !m.text.trim().is_empty() && !m.text.starts_with('[') {
        score += 2;
    }
    if !m.reactions.is_empty() {
        score += 1;
    }
    if !m.raw.is_empty() {
        score += 2;
    }
    if m.quote.is_some() {
        score += 2;
    }
    if m.rich.is_some() || m.rtf.is_some() {
        score += 2;
    }
    if !m.sender.is_empty() {
        score += 1;
    }
    score
}

/// Merge two copies of the same message, preferring non-empty fields from the richer copy.
pub fn merge_duplicate_message(existing: &mut domain::Message, incoming: domain::Message) {
    let inc_richer = msg_richness(&incoming) >= msg_richness(existing);
    let existing_had_id = !existing.id.is_empty();
    let incoming_has_id = !incoming.id.is_empty();
    if existing.id.is_empty() && !incoming.id.is_empty() {
        existing.id = incoming.id;
    }
    if existing.cli_id.is_empty() && !incoming.cli_id.is_empty() {
        existing.cli_id = incoming.cli_id;
    }
    if existing.sender_uid.is_empty() && !incoming.sender_uid.is_empty() {
        existing.sender_uid = incoming.sender_uid;
    }
    if existing.sender.is_empty() && !incoming.sender.is_empty() {
        existing.sender = incoming.sender;
    }
    match (&mut existing.attachment, incoming.attachment) {
        (None, Some(att)) => existing.attachment = Some(att),
        (Some(ex_att), Some(inc_att)) => {
            if ex_att.url.is_empty() && !inc_att.url.is_empty() {
                ex_att.url = inc_att.url;
            }
            if ex_att.href.is_empty() && !inc_att.href.is_empty() {
                ex_att.href = inc_att.href;
            }
            if ex_att.thumb.is_empty() && !inc_att.thumb.is_empty() {
                ex_att.thumb = inc_att.thumb;
            }
            if ex_att.title.is_empty() && !inc_att.title.is_empty() {
                ex_att.title = inc_att.title;
            }
            if ex_att.size == 0 && inc_att.size > 0 {
                ex_att.size = inc_att.size;
            }
            if ex_att.detail.is_empty() && !inc_att.detail.is_empty() {
                ex_att.detail = inc_att.detail;
            }
        }
        (_, None) => {}
    }
    if !incoming.text.trim().is_empty()
        && (existing.text.trim().is_empty()
            || (inc_richer
                && (existing.text.starts_with('[') || incoming.text.len() > existing.text.len())))
    {
        existing.text = incoming.text;
    }
    if incoming.reactions.len() > existing.reactions.len() {
        existing.reactions = incoming.reactions;
    }
    for (uid, name) in incoming.reaction_users {
        if !uid.is_empty() && !name.trim().is_empty() {
            existing
                .reaction_users
                .entry(uid)
                .and_modify(|cur| {
                    if cur.trim().is_empty() {
                        *cur = name.clone();
                    }
                })
                .or_insert(name);
        }
    }
    if existing.raw.is_empty() || (inc_richer && incoming.raw.len() > existing.raw.len()) {
        existing.raw = incoming.raw;
    }
    if existing.quote.is_none() {
        existing.quote = incoming.quote;
    }
    if existing.rich.is_none() {
        existing.rich = incoming.rich;
    }
    if existing.rtf.is_none() {
        existing.rtf = incoming.rtf;
    }
    if incoming.ts > 0
        && (existing.ts <= 0
            || (!existing_had_id && incoming_has_id)
            || (existing.mine && incoming_has_id))
    {
        existing.ts = incoming.ts;
    }
    if incoming.kind == "chat.undo" {
        existing.kind = incoming.kind;
    }
    if !existing.starred && incoming.starred {
        existing.starred = true;
    }
    if incoming.delivered {
        existing.delivered = true;
    }
    if incoming.seen {
        existing.seen = true;
    }
    if existing.pending && !incoming.pending {
        existing.pending = false;
    }
}

fn same_sender_for_cli_id(a: &domain::Message, b: &domain::Message) -> bool {
    if a.mine != b.mine {
        return false;
    }
    let a_uid = a.sender_uid.trim();
    let b_uid = b.sender_uid.trim();
    if !a_uid.is_empty() && !b_uid.is_empty() {
        return a_uid == b_uid;
    }
    true
}

pub fn dedupe_messages(msgs: &mut Vec<domain::Message>) {
    let mut seen_msg_id: HashMap<String, usize> = HashMap::with_capacity(msgs.len());
    let mut seen_cli_id: HashMap<(bool, String), Vec<usize>> = HashMap::with_capacity(msgs.len());
    let mut seen_key: HashMap<String, usize> = HashMap::with_capacity(msgs.len());
    let mut out: Vec<domain::Message> = Vec::with_capacity(msgs.len());

    for m in msgs.drain(..) {
        let matched = (!m.id.is_empty())
            .then(|| seen_msg_id.get(&m.id).copied())
            .flatten()
            .or_else(|| {
                (!m.cli_id.is_empty())
                    .then(|| {
                        seen_cli_id
                            .get(&(m.mine, m.cli_id.clone()))
                            .and_then(|idxs| {
                                idxs.iter().copied().find(|&pos| {
                                    let existing = &out[pos];
                                    let both_distinct_srv_ids = !existing.id.is_empty()
                                        && !m.id.is_empty()
                                        && existing.id != m.id;
                                    !both_distinct_srv_ids && same_sender_for_cli_id(existing, &m)
                                })
                            })
                    })
                    .flatten()
            })
            .or_else(|| {
                if !m.id.is_empty() {
                    let k = msg_key(&m);
                    (!k.is_empty()).then(|| seen_key.get(&k).copied()).flatten()
                } else {
                    None
                }
            });

        if let Some(pos) = matched {
            merge_duplicate_message(&mut out[pos], m);
            let merged = &out[pos];
            if !merged.id.is_empty() {
                seen_msg_id.insert(merged.id.clone(), pos);
            }
            if !merged.cli_id.is_empty() {
                let entry = seen_cli_id
                    .entry((merged.mine, merged.cli_id.clone()))
                    .or_default();
                if !entry.contains(&pos) {
                    entry.push(pos);
                }
            }
            if !merged.id.is_empty() {
                let k = msg_key(merged);
                if !k.is_empty() {
                    seen_key.insert(k, pos);
                }
            }
        } else {
            let pos = out.len();
            if !m.id.is_empty() {
                seen_msg_id.insert(m.id.clone(), pos);
            }
            if !m.cli_id.is_empty() {
                seen_cli_id
                    .entry((m.mine, m.cli_id.clone()))
                    .or_default()
                    .push(pos);
            }
            if !m.id.is_empty() {
                let k = msg_key(&m);
                if !k.is_empty() {
                    seen_key.insert(k, pos);
                }
            }
            out.push(m);
        }
    }

    out.sort_by_key(|m| m.ts);
    *msgs = out;
}

pub fn trim_messages_vec_to_window(msgs: &mut Vec<domain::Message>, keep: usize) -> bool {
    if msgs.len() <= MSG_WINDOW_MAX {
        return false;
    }
    let drop_n = msgs.len().saturating_sub(keep);
    if drop_n == 0 {
        return false;
    }
    msgs.drain(..drop_n);
    true
}

pub fn find_msg_pos(msgs: &[domain::Message], msg_id: &str, cli_id: &str) -> Option<usize> {
    if !msg_id.is_empty()
        && let Some(p) = msgs.iter().position(|m| m.id == msg_id)
    {
        return Some(p);
    }
    if !cli_id.is_empty()
        && let Some(p) = msgs.iter().position(|m| {
            m.cli_id == cli_id && (msg_id.is_empty() || m.id.is_empty() || m.id == msg_id)
        })
    {
        return Some(p);
    }
    None
}

pub fn day_of_with_offset(ts_ms: i64, offset: UtcOffset) -> (i32, u32, u32) {
    if ts_ms <= 0 {
        return (0, 0, 0);
    }
    let Ok(d) = OffsetDateTime::from_unix_timestamp(ts_ms / 1000) else {
        return (0, 0, 0);
    };
    let local = d.to_offset(offset);
    (local.year(), local.month() as u32, local.day() as u32)
}

pub fn day_of(ts_ms: i64) -> (i32, u32, u32) {
    let off = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    day_of_with_offset(ts_ms, off)
}

pub fn is_system_msg(m: &domain::Message) -> bool {
    m.kind == "sys" || m.kind == "system" || m.kind.starts_with("group.") || m.kind == "chat.undo"
}

pub fn same_sender_msg(a: &domain::Message, b: &domain::Message) -> bool {
    if a.mine != b.mine {
        return false;
    }
    if !a.sender_uid.is_empty() && !b.sender_uid.is_empty() {
        return a.sender_uid == b.sender_uid;
    }
    if !a.sender.is_empty() && !b.sender.is_empty() {
        return a.sender == b.sender;
    }
    true
}

pub fn same_group_msg(a: &domain::Message, b: &domain::Message, offset: UtcOffset) -> bool {
    !is_system_msg(a)
        && !is_system_msg(b)
        && same_sender_msg(a, b)
        && day_of_with_offset(a.ts, offset) == day_of_with_offset(b.ts, offset)
        && (b.ts - a.ts).abs() < 5 * 60 * 1000
}

pub fn is_media_kind(kind: &str) -> bool {
    matches!(kind, "img" | "image" | "video" | "gif")
}

pub fn is_pure_visual_media(m: &domain::Message) -> bool {
    !msg_is_recalled(m)
        && m.quote.is_none()
        && m.attachment.as_ref().is_some_and(|a| {
            is_media_kind(&a.kind)
                && (!a.url.is_empty() || !a.href.is_empty() || !a.thumb.is_empty())
        })
}

pub fn is_media_message(m: &domain::Message) -> bool {
    !msg_is_recalled(m)
        && m.attachment
            .as_ref()
            .is_some_and(|a| is_media_kind(&a.kind))
}

/// Find contiguous photo/video indices in the same sender visual album as `idx`.
pub fn media_run_for_idx(msgs: &[domain::Message], offset: UtcOffset, idx: usize) -> Vec<usize> {
    let Some(cur) = msgs.get(idx) else {
        return Vec::new();
    };
    if !is_pure_visual_media(cur) {
        return vec![idx];
    }
    let mut start = idx;
    while start > 0 {
        let prev = &msgs[start - 1];
        let now = &msgs[start];
        if is_pure_visual_media(prev) && same_group_msg(prev, now, offset) {
            start -= 1;
        } else {
            break;
        }
    }
    let mut end = idx;
    while end + 1 < msgs.len() {
        let now = &msgs[end];
        let next = &msgs[end + 1];
        if is_pure_visual_media(next) && same_group_msg(now, next, offset) {
            end += 1;
        } else {
            break;
        }
    }
    (start..=end).collect()
}

pub fn original_media_url(m: &domain::Message) -> String {
    let Some(att) = &m.attachment else {
        return String::new();
    };
    if !att.href.is_empty() {
        att.href.clone()
    } else if !att.url.is_empty() {
        att.url.clone()
    } else {
        att.thumb.clone()
    }
}

pub fn pick_media_url(m: &domain::Message) -> String {
    let Some(att) = &m.attachment else {
        return String::new();
    };
    if !att.url.is_empty() {
        att.url.clone()
    } else if !att.href.is_empty() {
        att.href.clone()
    } else {
        att.thumb.clone()
    }
}

pub fn media_is_video(m: &domain::Message) -> bool {
    m.attachment.as_ref().is_some_and(|a| {
        a.kind == "video" || is_video_media_url(&a.href) || is_video_media_url(&a.url)
    })
}

pub fn media_file_name(m: &domain::Message) -> String {
    let title = msg_title(m).trim();
    if !title.is_empty() {
        return title.to_string();
    }
    let att_kind = m.attachment.as_ref().map(|a| a.kind.as_str()).unwrap_or("");
    let ext = if att_kind == "video" || is_video_media_url(msg_url(m)) {
        "mp4"
    } else if att_kind == "gif" {
        "gif"
    } else {
        "jpg"
    };
    let stem = if !m.id.is_empty() {
        m.id.as_str()
    } else if !m.cli_id.is_empty() {
        m.cli_id.as_str()
    } else {
        "media"
    };
    format!("zaly-{stem}.{ext}")
}

pub fn file_name_hint(m: &domain::Message) -> String {
    let title = msg_title(m).trim();
    if !title.is_empty() {
        return title.to_string();
    }
    let raw = msg_url(m)
        .split('?')
        .next()
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .trim();
    if !raw.is_empty() {
        raw.to_string()
    } else {
        media_file_name(m)
    }
}

fn lightbox_caption_of(m: &domain::Message) -> String {
    let from_text = m.text.trim();
    if !from_text.is_empty()
        && !matches!(
            from_text,
            "[Ảnh]"
                | "[Hình ảnh]"
                | "[Photo]"
                | "[Image]"
                | "[Video]"
                | "[GIF]"
                | "[Tệp]"
                | "[File]"
        )
    {
        return from_text.to_string();
    }
    if let Some(att) = &m.attachment {
        let title = att.title.trim();
        if !title.is_empty() && !title.starts_with("zaly-") {
            return title.to_string();
        }
    }
    String::new()
}

fn populate_lightbox_item_meta(item: &mut LightboxItem, thread_id: &str, m: &domain::Message) {
    item.thread_id = thread_id.to_string();
    item.msg_id = m.id.clone();
    item.cli_id = m.cli_id.clone();
    item.sender = m.sender.clone();
    item.sender_uid = m.sender_uid.clone();
    item.mine = m.mine;
    item.ts = m.ts;
    item.caption = lightbox_caption_of(m);
}

pub fn media_menu_of(
    msgs: &[domain::Message],
    offset: UtcOffset,
    thread_id: &str,
    idx: usize,
) -> Option<MediaMenu> {
    let m = msgs.get(idx)?;
    if !is_media_message(m) {
        return None;
    }
    let run = media_run_for_idx(msgs, offset, idx);
    let mut items = Vec::with_capacity(run.len());
    let mut clicked = 0usize;
    for &i in &run {
        let Some(item_msg) = msgs.get(i) else {
            continue;
        };
        let url = original_media_url(item_msg);
        if url.is_empty() {
            continue;
        }
        if i == idx {
            clicked = items.len();
        }
        let mut lb = LightboxItem::media(
            url,
            msg_thumb(item_msg).to_string(),
            media_is_video(item_msg),
        );
        populate_lightbox_item_meta(&mut lb, thread_id, item_msg);
        items.push(lb);
    }
    let url = original_media_url(m);
    if items.is_empty() && !url.is_empty() {
        let mut lb = LightboxItem::media(
            url.clone(),
            msg_thumb(m).to_string(),
            media_is_video(m) || is_video_media_url(&url),
        );
        populate_lightbox_item_meta(&mut lb, thread_id, m);
        items.push(lb);
    }
    Some(MediaMenu {
        items,
        clicked,
        url,
        file_name: media_file_name(m),
        is_video: media_is_video(m),
    })
}

/// Target metadata for selecting the initial media item in [`build_lightbox_gallery_filtered`].
pub struct LightboxClickedTarget<'a> {
    pub url: &'a str,
    pub thumb: &'a str,
    pub video: bool,
    pub thread_id: &'a str,
    pub msg_id: &'a str,
    pub cli_id: &'a str,
}

/// Build an ordered lightbox gallery spanning visible media messages in the active conversation.
pub fn build_lightbox_gallery(
    msgs: &[domain::Message],
    clicked_url: &str,
    clicked_thumb: &str,
    clicked_video: bool,
    clicked_thread_id: &str,
    clicked_msg_id: &str,
    clicked_cli_id: &str,
) -> LightboxState {
    let target = LightboxClickedTarget {
        url: clicked_url,
        thumb: clicked_thumb,
        video: clicked_video,
        thread_id: clicked_thread_id,
        msg_id: clicked_msg_id,
        cli_id: clicked_cli_id,
    };
    build_lightbox_gallery_filtered(msgs, &target, false)
}

/// Normalize a media URL into a stable deduplication key (strips scheme `http`/`https`
/// differences and ephemeral CDN query tokens such as `ts`, `key`, `sig`, `token`, `expires`).
pub fn canonical_media_dedupe_key(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let https = format!("https://{rest}");
        return zalo_engine::media::media_file_key(&https);
    }
    if trimmed.starts_with("https://") {
        return zalo_engine::media::media_file_key(trimmed);
    }
    trimmed.to_string()
}

/// Build an ordered lightbox gallery, hiding `m.hidden` messages unless `reveal_hidden` is `true`.
pub fn build_lightbox_gallery_filtered(
    msgs: &[domain::Message],
    clicked: &LightboxClickedTarget<'_>,
    reveal_hidden: bool,
) -> LightboxState {
    let mut items: Vec<LightboxItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut found_idx: Option<usize> = None;
    let clicked_key = canonical_media_dedupe_key(clicked.url);
    let clicked_thumb_key = canonical_media_dedupe_key(clicked.thumb);

    let clicked_suppressed = msgs.iter().any(|m| {
        let is_target = (!clicked.msg_id.is_empty() && m.id == clicked.msg_id)
            || (!clicked.cli_id.is_empty() && m.cli_id == clicked.cli_id);
        is_target && ((m.hidden && !reveal_hidden) || msg_is_recalled(m))
    });

    for m in msgs {
        if (m.hidden && !reveal_hidden) || !is_media_message(m) {
            continue;
        }
        let media_url = original_media_url(m);
        if media_url.is_empty() {
            continue;
        }
        let thumb = msg_thumb(m);
        let video = media_is_video(m);
        let dedupe_key = canonical_media_dedupe_key(&media_url);
        let thumb_key = canonical_media_dedupe_key(thumb);
        let matches_clicked = (!clicked.msg_id.is_empty() && m.id == clicked.msg_id)
            || (!clicked.cli_id.is_empty() && m.cli_id == clicked.cli_id)
            || media_url == clicked.url
            || (!clicked_key.is_empty() && dedupe_key == clicked_key)
            || (!clicked.thumb.is_empty()
                && (thumb == clicked.thumb
                    || (!clicked_thumb_key.is_empty() && thumb_key == clicked_thumb_key)));

        if seen.insert(dedupe_key.clone()) {
            let idx = items.len();
            let mut item = LightboxItem::media(media_url, thumb.to_string(), video);
            populate_lightbox_item_meta(&mut item, clicked.thread_id, m);
            items.push(item);
            if matches_clicked && found_idx.is_none() {
                found_idx = Some(idx);
            }
        } else if matches_clicked && found_idx.is_none() {
            found_idx = items
                .iter()
                .position(|it| canonical_media_dedupe_key(&it.url) == dedupe_key);
        }
    }

    let index = if let Some(i) = found_idx {
        i
    } else if !clicked_key.is_empty()
        && let Some(pos) = items
            .iter()
            .position(|it| canonical_media_dedupe_key(&it.url) == clicked_key)
    {
        pos
    } else if !clicked.url.is_empty() && !clicked_suppressed {
        let mut fallback = LightboxItem::media(
            clicked.url.to_string(),
            clicked.thumb.to_string(),
            clicked.video,
        );
        fallback.thread_id = clicked.thread_id.to_string();
        fallback.msg_id = clicked.msg_id.to_string();
        fallback.cli_id = clicked.cli_id.to_string();
        items.push(fallback);
        items.len().saturating_sub(1)
    } else {
        0
    };

    LightboxState { items, index }
}

const MAX_MEDIA_ROT_FILE_BYTES: u64 = 2 * 1024 * 1024;

pub fn load_media_rot_from_disk(data_dir: &Path) -> MediaRotation {
    let path = data_dir.join(MEDIA_ROT_FILENAME);
    let Ok(meta) = std::fs::symlink_metadata(&path) else {
        return MediaRotation::default();
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_MEDIA_ROT_FILE_BYTES {
        return MediaRotation::default();
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return MediaRotation::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_media_rot_to_disk(data_dir: &Path, rot: &MediaRotation) {
    if !data_dir.exists() && std::fs::create_dir_all(data_dir).is_err() {
        return;
    }
    if zaly_platform::process::verify_private_dir(data_dir).is_err() {
        return;
    }
    let path = data_dir.join(MEDIA_ROT_FILENAME);
    if let Ok(json) = serde_json::to_string(rot) {
        let _ = zaly_platform::process::write_atomic_private(&path, json.as_bytes());
    }
}

pub fn resolve_msg_owner_uid_for_protocol(
    m: &domain::Message,
    active_tid: &str,
    my_uid: &str,
) -> String {
    if !m.sender_uid.trim().is_empty() {
        return m.sender_uid.trim().to_string();
    }
    if m.mine && !my_uid.trim().is_empty() {
        return my_uid.trim().to_string();
    }
    active_tid.trim().to_string()
}

pub fn is_weak_preview(preview: &str) -> bool {
    let t = preview.trim();
    t.is_empty()
        || matches!(
            t,
            "[Ảnh]"
                | "[Hình ảnh]"
                | "[Photo]"
                | "[Video]"
                | "[GIF]"
                | "[Sticker]"
                | "[Tệp]"
                | "[File]"
                | "[Tin nhắn thoại]"
                | "[Voice]"
                | "[Vị trí]"
                | "[Tin nhắn]"
                | "[Danh thiếp]"
                | "[Liên kết]"
        )
}

pub fn sync_thread_preview(
    threads: &mut [domain::Thread],
    tid: &str,
    msgs: &[domain::Message],
) -> bool {
    let Some(last) = msgs.last() else {
        return false;
    };
    let Some(th) = threads.iter_mut().find(|t| t.id == tid) else {
        return false;
    };
    let preview = zalo_engine::messaging::preview_text_of(last);
    let ts = last.ts;
    let mut changed = false;
    if ts >= th.last_ts
        && !preview.is_empty()
        && !(is_weak_preview(&preview) && !is_weak_preview(&th.last))
    {
        if th.last != preview {
            th.last = preview;
            changed = true;
        }
        if th.last_ts != ts {
            th.last_ts = ts;
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn dedupe_messages_preserves_distinct_senders_with_same_cli_id() {
        let mut msgs = vec![
            domain::Message {
                id: "m1".into(),
                cli_id: "shared-cli".into(),
                mine: true,
                sender_uid: "me".into(),
                text: "original".into(),
                ts: 1000,
                ..Default::default()
            },
            domain::Message {
                id: "m2".into(),
                cli_id: "shared-cli".into(),
                mine: false,
                sender_uid: "attacker".into(),
                text: "spoofed".into(),
                ts: 1001,
                ..Default::default()
            },
        ];
        dedupe_messages(&mut msgs);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].text, "original");
        assert_eq!(msgs[1].text, "spoofed");
    }

    #[test]
    fn dedupe_messages_and_find_msg_pos_do_not_merge_distinct_server_ids_by_cli_id() {
        let mut msgs = vec![
            domain::Message {
                id: "srv-1".into(),
                cli_id: "c-dup".into(),
                mine: true,
                sender_uid: "me".into(),
                text: "first".into(),
                ts: 1000,
                ..Default::default()
            },
            domain::Message {
                id: "srv-2".into(),
                cli_id: "c-dup".into(),
                mine: true,
                sender_uid: "me".into(),
                text: "second".into(),
                ts: 1001,
                ..Default::default()
            },
        ];
        dedupe_messages(&mut msgs);
        assert_eq!(msgs.len(), 2);
        assert_eq!(find_msg_pos(&msgs, "srv-unknown", "c-dup"), None);
        assert_eq!(find_msg_pos(&msgs, "srv-2", "c-dup"), Some(1));
    }

    #[test]
    fn build_lightbox_gallery_filters_hidden_and_recalled_messages() {
        let hidden_img = domain::Message {
            id: "m1".into(),
            hidden: true,
            attachment: Some(domain::Attachment {
                kind: "image".into(),
                url: "https://cdn.zdn.vn/hidden.jpg".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let recalled_img = domain::Message {
            id: "m2".into(),
            kind: "recall".into(),
            attachment: Some(domain::Attachment {
                kind: "image".into(),
                url: "https://cdn.zdn.vn/recalled.jpg".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let visible_img = domain::Message {
            id: "m3".into(),
            attachment: Some(domain::Attachment {
                kind: "image".into(),
                url: "https://cdn.zdn.vn/visible.jpg".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let msgs = vec![hidden_img, recalled_img, visible_img];

        let target = LightboxClickedTarget {
            url: "https://cdn.zdn.vn/hidden.jpg",
            thumb: "",
            video: false,
            thread_id: "t1",
            msg_id: "m1",
            cli_id: "",
        };
        let lb_hidden = build_lightbox_gallery_filtered(&msgs, &target, false);
        assert_eq!(lb_hidden.items.len(), 1);
        assert_eq!(lb_hidden.items[0].url, "https://cdn.zdn.vn/visible.jpg");

        let lb_revealed = build_lightbox_gallery_filtered(&msgs, &target, true);
        assert_eq!(lb_revealed.items.len(), 2);
    }

    #[test]
    fn dedupe_messages_merges_reaction_users_without_clobbering_known_names() {
        let mut first = domain::Message {
            id: "m100".into(),
            cli_id: "c100".into(),
            ts: 10_000,
            ..Default::default()
        };
        first.reaction_users.insert("u1".into(), "An".into());
        first.reaction_users.insert("u2".into(), "".into());

        let mut second = domain::Message {
            id: "m100".into(),
            cli_id: "c100".into(),
            ts: 10_000,
            ..Default::default()
        };
        second.reaction_users.insert("u1".into(), "Other".into());
        second.reaction_users.insert("u2".into(), "Bình".into());
        second.reaction_users.insert("u3".into(), "Chi".into());

        let mut list = vec![first, second];
        dedupe_messages(&mut list);
        assert_eq!(list.len(), 1);
        assert_eq!(
            list[0].reaction_users.get("u1").map(String::as_str),
            Some("An")
        );
        assert_eq!(
            list[0].reaction_users.get("u2").map(String::as_str),
            Some("Bình")
        );
        assert_eq!(
            list[0].reaction_users.get("u3").map(String::as_str),
            Some("Chi")
        );
    }

    #[test]
    fn build_lightbox_gallery_dedupes_url_variants_and_preserves_order() {
        let make_img = |id: &str, url: &str, ts: i64| domain::Message {
            id: id.into(),
            ts,
            attachment: Some(domain::Attachment {
                kind: "image".into(),
                url: url.into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let msgs = vec![
            make_img("m1", "https://cdn.zdn.vn/a.jpg?ts=100&sig=aa", 100),
            make_img("m2", "https://cdn.zdn.vn/b.jpg?key=1", 200),
            make_img("m3", "http://cdn.zdn.vn/a.jpg?sig=bb&ts=999", 300),
        ];
        let target = LightboxClickedTarget {
            url: "https://cdn.zdn.vn/b.jpg?token=xyz",
            thumb: "",
            video: false,
            thread_id: "t1",
            msg_id: "",
            cli_id: "",
        };
        let lb = build_lightbox_gallery_filtered(&msgs, &target, false);
        assert_eq!(lb.items.len(), 2);
        assert_eq!(lb.items[0].msg_id, "m1");
        assert_eq!(lb.items[1].msg_id, "m2");
        assert_eq!(lb.index, 1);
    }
}
