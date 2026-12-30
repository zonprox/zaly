//! Thread merging, unread resolution, preload message ingestion, and metadata enrichment.

use std::collections::{BTreeSet, HashMap, HashSet};

use serde_json::{Value, json};
use zalo_domain::model::conversation::ConversationRow;
use zalo_storage::Db;

use super::helpers::media_label;
use crate::social::resolve::looks_like_global_id;

pub(crate) fn is_group_thread(thread_id: &str) -> bool {
    if looks_like_global_id(thread_id) {
        return false;
    }
    thread_id.len() > 15 && !thread_id.chars().all(|c| c.is_ascii_digit())
}

fn thread_is_group(thread_id: &str, group_ids: &HashSet<String>) -> bool {
    is_group_thread(thread_id) || group_ids.contains(thread_id)
}

pub(crate) fn numeric_id_or_zero(id: &str) -> i64 {
    id.trim().parse::<i64>().unwrap_or(0)
}

pub(crate) fn format_sidebar_preview(
    is_group: bool,
    direction: &str,
    sender: &str,
    text: &str,
) -> String {
    let body = text.trim();
    if body.is_empty() {
        return String::new();
    }
    if direction == "me" {
        if body.starts_with("Bạn:") || body.starts_with("You:") {
            body.to_string()
        } else {
            format!("Bạn: {body}")
        }
    } else if is_group {
        let s = sender.trim();
        let valid_name =
            !s.is_empty() && !looks_like_global_id(s) && !s.bytes().all(|b| b.is_ascii_digit());
        if valid_name && !body.starts_with(&format!("{s}:")) {
            format!("{s}: {body}")
        } else {
            body.to_string()
        }
    } else {
        body.to_string()
    }
}

pub(crate) fn is_member_count_preview(s: &str) -> bool {
    let Some(rest) = s.strip_suffix(" thành viên") else {
        return false;
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
}

pub(crate) fn registry_last_is_hidden_or_deleted(db: &Db, r: &ConversationRow) -> bool {
    if r.last_ts <= 0 && r.last_msg_id.trim().is_empty() && r.last_cli_msg_id.trim().is_empty() {
        return false;
    }
    let mid = (!r.last_msg_id.trim().is_empty() && r.last_msg_id != "0")
        .then_some(r.last_msg_id.as_str());
    let cid = (!r.last_cli_msg_id.trim().is_empty() && r.last_cli_msg_id != "0")
        .then_some(r.last_cli_msg_id.as_str());
    db.is_message_trashed_or_hidden(&r.id, mid, cid, r.last_ts)
        || db.is_message_deleted(&r.id, mid, cid, r.last_ts)
}

pub(crate) fn resolve_unread(
    r: Option<&ConversationRow>,
    hint: i64,
    in_unread_set: bool,
    watermark: Option<&str>,
    db: &Db,
    id: &str,
) -> i64 {
    let locally_read = r
        .map(|row| {
            if row.last_seen_ts <= 0 {
                return false;
            }
            if row.last_ts < row.last_seen_ts {
                return true;
            }
            if row.last_ts == row.last_seen_ts {
                let last_mid = numeric_id_or_zero(&row.last_msg_id);
                let seen_mid = numeric_id_or_zero(&row.last_seen_msg_id);
                return !(last_mid > 0 && seen_mid > 0 && last_mid > seen_mid);
            }
            false
        })
        .unwrap_or(false);
    let empty_thread = r
        .map(|row| row.last_ts == 0 && row.last_msg_id.trim().is_empty())
        .unwrap_or(false)
        && hint == 0
        && !in_unread_set;
    if empty_thread {
        return 0;
    }
    let reg_n = match r {
        Some(row) if !locally_read => row.unread.max(0),
        _ => 0,
    };
    let mut n;
    if locally_read {
        n = 0;
    } else if let Some(w) = watermark {
        let local_seen_ts = r.map(|row| row.last_seen_ts).unwrap_or(0);
        let seen_mid_hint = Some(w);
        n = match db.msg_ts_by_id(id, w) {
            Some(ts_w) => {
                db.count_unread_after_with_watermark(id, ts_w.max(local_seen_ts), seen_mid_hint)
            }
            None => {
                let last_id = r
                    .map(|row| numeric_id_or_zero(&row.last_msg_id))
                    .unwrap_or(0);
                if last_id > 0 && numeric_id_or_zero(w) >= last_id {
                    0
                } else {
                    reg_n
                }
            }
        };
    } else if let Some(ts_seen) = r.map(|row| row.last_seen_ts).filter(|t| *t > 0) {
        let seen_mid = r
            .map(|row| row.last_seen_msg_id.as_str())
            .filter(|s| !s.trim().is_empty());
        n = db
            .count_unread_after_with_watermark(id, ts_seen, seen_mid)
            .max(reg_n);
    } else {
        n = reg_n;
    }
    if hint > 0 && !locally_read {
        n = n.max(hint);
    }
    let floor = if !locally_read && (hint > 0 || in_unread_set) {
        1
    } else {
        0
    };
    n.max(floor)
}

fn persist_unread(db: &Db, computed: &HashMap<String, i64>, reg: &HashMap<&str, &ConversationRow>) {
    let diffs: Vec<(&str, i64)> = computed
        .iter()
        .filter_map(|(id, n)| {
            let trimmed = id.trim();
            if trimmed.is_empty() || trimmed == "0" {
                return None;
            }
            let cur = reg.get(trimmed).map(|r| r.unread).unwrap_or(0);
            (*n != cur).then_some((trimmed, *n))
        })
        .collect();
    if !diffs.is_empty() {
        db.batch_sync_unread_counts(&diffs);
    }
}

pub(crate) struct MergeSourcesInput<'a> {
    pub out: &'a mut Vec<Value>,
    pub last_by_thread: &'a HashMap<String, (String, i64, i64)>,
    pub unread: &'a HashSet<String>,
    pub watermarks: &'a HashMap<String, String>,
    pub registry: &'a [ConversationRow],
    pub db: &'a Db,
    pub me_uid: &'a str,
    pub names: &'a HashMap<String, String>,
    pub group_ids: &'a HashSet<String>,
}

pub(crate) fn merge_thread_sources(input: MergeSourcesInput<'_>) {
    let MergeSourcesInput {
        out,
        last_by_thread,
        unread,
        watermarks,
        registry,
        db,
        me_uid,
        names,
        group_ids,
    } = input;

    let reg: HashMap<&str, &ConversationRow> =
        registry.iter().map(|r| (r.id.as_str(), r)).collect();
    let send2me_id = db
        .setting("send2me_id")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "0");
    let deleted_cutoffs = db.deleted_thread_cutoffs().unwrap_or_default();
    let replied_threads = db.replied_thread_ids();

    for t in out.iter_mut() {
        let id = t
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let r = reg.get(id.as_str());
        let hidden = t.get("hidden").and_then(Value::as_bool).unwrap_or(false)
            || r.map(|x| x.hidden).unwrap_or(false);
        t["hidden"] = json!(hidden);
        let is_cloud_match = (!me_uid.is_empty() && id == me_uid)
            || send2me_id.as_deref() == Some(id.as_str())
            || r.is_some_and(|x| x.conv_type == "cloud")
            || t.get("cloud").and_then(Value::as_bool).unwrap_or(false);
        if is_cloud_match {
            let existing_name = t
                .get("cloud")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                .then(|| t.get("name").and_then(Value::as_str))
                .flatten()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    r.filter(|x| x.conv_type == "cloud")
                        .map(|x| x.name.as_str())
                        .filter(|s| !s.trim().is_empty())
                })
                .unwrap_or("");
            let resolved_name = zalo_domain::model::resolve_cloud_display_name(existing_name, &id);
            t["cloud"] = json!(true);
            t["name"] = json!(resolved_name);
            t["oa"] = json!(false);
            t["isFriend"] = json!(false);
        }
        let Some(r) = r else { continue };
        if r.muted {
            t["muted"] = json!(true);
        }
        if r.pinned {
            t["pinned"] = json!(true);
        }
        if r.conv_type == "oa" && !is_cloud_match {
            t["oa"] = json!(true);
        }
        if r.conv_type == "group" {
            t["group"] = json!(true);
        }
        if t.get("avatar")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .is_empty()
            && !r.avatar.trim().is_empty()
        {
            t["avatar"] = json!(r.avatar.clone());
        }
        if t.get("group").and_then(Value::as_bool).unwrap_or(false)
            && t.get("member").and_then(Value::as_i64).unwrap_or(0) <= 0
            && r.member_count > 0
        {
            t["member"] = json!(r.member_count);
        }
        if t.get("group").and_then(Value::as_bool).unwrap_or(false) && !r.member_avatars.is_empty()
        {
            let has_avs = t
                .get("memberAvatars")
                .and_then(Value::as_array)
                .map(|a| !a.is_empty())
                .unwrap_or(false);
            if !has_avs {
                t["memberAvatars"] = json!(r.member_avatars);
            }
        }
        let name_is_fallback = t.get("name").and_then(|x| x.as_str()) == Some(id.as_str())
            || t.get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .is_empty();
        if name_is_fallback && !r.name.trim().is_empty() {
            t["name"] = json!(r.name.clone());
        }
        let reg_last_suppressed = registry_last_is_hidden_or_deleted(db, r)
            || deleted_cutoffs
                .get(id.as_str())
                .is_some_and(|&cutoff| r.last_ts <= cutoff);
        let cur_ts = t.get("lastTs").and_then(|x| x.as_i64()).unwrap_or(0);
        if !reg_last_suppressed {
            if r.last_ts > cur_ts {
                t["lastTs"] = json!(r.last_ts);
                if !r.last_text.trim().is_empty() {
                    t["last"] = json!(r.last_text.clone());
                }
            } else if r.last_ts == cur_ts
                && t.get("last")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim()
                    .is_empty()
                && !r.last_text.trim().is_empty()
            {
                t["last"] = json!(r.last_text.clone());
            }
        }
    }

    let mut computed: HashMap<String, i64> = HashMap::new();
    for t in out.iter_mut() {
        let id = t
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let deleted_cutoff = deleted_cutoffs.get(&id).copied();
        let cur_ts = t.get("lastTs").and_then(|x| x.as_i64()).unwrap_or(0);
        let suppressed_by_delete = deleted_cutoff.is_some_and(|c| {
            cur_ts <= c && !last_by_thread.get(&id).is_some_and(|(_, t2, _)| *t2 > c)
        });
        let n = if suppressed_by_delete {
            t["last"] = json!("");
            t["lastTs"] = json!(0);
            0
        } else {
            let hint = last_by_thread.get(&id).map(|(_, _, c)| *c).unwrap_or(0);
            resolve_unread(
                reg.get(id.as_str()).copied(),
                hint,
                unread.contains(&id),
                watermarks.get(&id).map(String::as_str),
                db,
                &id,
            )
        };
        t["unread"] = json!(n);
        computed.insert(id, n);
    }
    persist_unread(db, &computed, &reg);

    let known: HashSet<String> = out
        .iter()
        .filter_map(|t| t.get("id").and_then(|x| x.as_str()).map(str::to_string))
        .collect();
    let mut candidates: BTreeSet<&str> = BTreeSet::new();
    for id in last_by_thread.keys().map(|k| k.as_str()) {
        candidates.insert(id);
    }
    for r in registry {
        candidates.insert(&r.id);
    }
    if let Some(ref cid) = send2me_id {
        candidates.insert(cid.as_str());
    }
    let extra_ids: Vec<String> = candidates
        .iter()
        .copied()
        .filter(|id| !id.is_empty() && *id != "0" && !known.contains(*id))
        .map(str::to_string)
        .collect();
    let extra_previews = db.latest_previews_batch(&extra_ids);
    for id in candidates {
        if id.is_empty() || id == "0" || known.contains(id) {
            continue;
        }
        let r = reg.get(id);
        let mut preview = String::new();
        let mut ts = 0i64;
        let mut count = 0i64;
        if let Some((text, t2, c)) = last_by_thread.get(id) {
            ts = *t2;
            count = *c;
            if !text.trim().is_empty() {
                preview = text.chars().take(120).collect();
            }
        }
        if let Some(r) = r
            && !registry_last_is_hidden_or_deleted(db, r)
            && (r.last_ts > ts || (r.last_ts == ts && preview.trim().is_empty()))
        {
            if r.last_ts >= ts && !r.last_text.trim().is_empty() {
                preview = r.last_text.clone();
            }
            ts = ts.max(r.last_ts);
        }
        let cloud = (!me_uid.is_empty() && id == me_uid)
            || send2me_id.as_deref() == Some(id)
            || r.map(|x| x.conv_type == "cloud").unwrap_or(false);
        let group =
            r.map(|x| x.conv_type == "group").unwrap_or(false) || thread_is_group(id, group_ids);
        let oa = !cloud && r.map(|x| x.conv_type == "oa").unwrap_or(false);
        if let Some((mt, text, t2, dir, sender)) = extra_previews.get(id) {
            let t2 = *t2;
            if t2 > 0 && t2 >= ts {
                let label = if text.trim().is_empty() || text == "[Tin nhắn]" {
                    media_label(mt).to_string()
                } else {
                    text.chars().take(120).collect()
                };
                let formatted = format_sidebar_preview(group, dir, sender, &label);
                if !formatted.is_empty() {
                    preview = formatted;
                }
                ts = t2;
            }
        }
        let remembered = r
            .map(|x| x.name.clone())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| names.get(id).filter(|s| !s.trim().is_empty()).cloned());
        let name = if cloud {
            let cloud_raw = r
                .filter(|x| x.conv_type == "cloud")
                .map(|x| x.name.as_str())
                .unwrap_or("");
            zalo_domain::model::resolve_cloud_display_name(cloud_raw, id)
        } else if let Some(n) = remembered {
            n
        } else if group {
            format!("Nhóm {id}")
        } else if id.chars().count() > 6 {
            let tail: String = id
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!("Người dùng …{tail}")
        } else {
            format!("Người dùng {id}")
        };
        if !cloud
            && ts == 0
            && preview.is_empty()
            && r.map(|x| x.name.is_empty() && !x.hidden).unwrap_or(true)
        {
            continue;
        }
        if deleted_cutoffs.get(id).is_some_and(|&c| ts <= c) {
            continue;
        }
        let hidden = r.map(|x| x.hidden).unwrap_or(false);
        let unread_n = resolve_unread(
            r.copied(),
            count,
            unread.contains(id),
            watermarks.get(id).map(String::as_str),
            db,
            id,
        );
        computed.insert(id.to_string(), unread_n);
        let member_avatars: Vec<String> = if group {
            r.map(|x| x.member_avatars.clone()).unwrap_or_default()
        } else {
            Vec::new()
        };
        let is_stranger_type = r.map(|x| x.conv_type == "stranger").unwrap_or(false);
        let is_friend =
            !group && !oa && !cloud && !is_stranger_type && replied_threads.contains(id);
        out.push(json!({
            "id": id,
            "name": name,
            "last": preview,
            "lastTs": ts,
            "unread": unread_n,
            "avatar": r.map(|x| x.avatar.clone()).unwrap_or_default(),
            "memberAvatars": member_avatars,
            "group": group,
            "oa": oa,
            "cloud": cloud,
            "isFriend": is_friend,
            "hidden": hidden,
            "muted": r.map(|x| x.muted).unwrap_or(false),
            "pinned": r.map(|x| x.pinned).unwrap_or(false),
            "member": r.map(|x| x.member_count).unwrap_or(0),
            "derived": true,
        }));
    }
    persist_unread(db, &computed, &reg);

    let unread_ids: Vec<String> = out
        .iter()
        .filter(|t| t.get("unread").and_then(Value::as_i64).unwrap_or(0) > 0)
        .filter_map(|t| t.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let mention_unreads = db.unread_mention_thread_ids(me_uid, &unread_ids);
    for t in out.iter_mut() {
        let id = t.get("id").and_then(Value::as_str).unwrap_or("");
        let has_unread = t.get("unread").and_then(Value::as_i64).unwrap_or(0) > 0;
        t["unreadMention"] = json!(has_unread && mention_unreads.contains(id));
    }

    out.sort_by(|a, b| {
        let ta = a["lastTs"].as_i64().unwrap_or(0);
        let tb = b["lastTs"].as_i64().unwrap_or(0);
        tb.cmp(&ta)
            .then_with(|| {
                a["name"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["name"].as_str().unwrap_or(""))
            })
            .then_with(|| {
                a["id"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["id"].as_str().unwrap_or(""))
            })
    });
}
