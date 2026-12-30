//! Internal mappers for conversation threads, labels, pin lists, and sorting.

use serde_json::Value;
use zalo_domain::model::conversation::{ConvLabel, LabelState, Thread};

use super::{bool_of, num_of, str_of};

pub(crate) fn default_label_palette() -> Vec<ConvLabel> {
    vec![
        ConvLabel {
            id: 1,
            text: "Khách hàng".into(),
            color: "#ef4444".into(),
            conversations: vec![],
        },
        ConvLabel {
            id: 2,
            text: "Gia đình".into(),
            color: "#f97316".into(),
            conversations: vec![],
        },
        ConvLabel {
            id: 3,
            text: "Công việc".into(),
            color: "#eab308".into(),
            conversations: vec![],
        },
        ConvLabel {
            id: 4,
            text: "Bạn bè".into(),
            color: "#22c55e".into(),
            conversations: vec![],
        },
        ConvLabel {
            id: 5,
            text: "Trả lời sau".into(),
            color: "#3b82f6".into(),
            conversations: vec![],
        },
    ]
}

pub(crate) fn parse_labels_value(v: &Value) -> LabelState {
    let version = v
        .get("version")
        .or_else(|| v.pointer("/data/version"))
        .and_then(|x| x.as_i64())
        .unwrap_or(0);
    let raw_data = v
        .get("labelData")
        .or_else(|| v.pointer("/data/labelData"))
        .cloned()
        .unwrap_or(Value::Null);
    let arr = match raw_data {
        Value::String(s) => serde_json::from_str::<Value>(&s)
            .ok()
            .and_then(|x| x.as_array().cloned())
            .unwrap_or_default(),
        Value::Array(a) => a,
        _ => Vec::new(),
    };
    let mut labels = Vec::new();
    for item in arr {
        let id = item.get("id").and_then(|x| x.as_i64()).unwrap_or(0);
        let text = item
            .get("text")
            .or_else(|| item.get("name"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if id == 0 || text.is_empty() {
            continue;
        }
        let color = item
            .get("color")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("#3b82f6")
            .to_string();
        let conversations: Vec<String> = item
            .get("conversations")
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| {
                        x.as_str()
                            .map(String::from)
                            .or_else(|| x.as_i64().map(|n| n.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        labels.push(ConvLabel {
            id,
            text,
            color,
            conversations,
        });
    }
    if labels.is_empty() {
        labels = default_label_palette();
    }
    LabelState { version, labels }
}

pub(crate) fn extract_id_list(v: &Value, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let collect_arr = |arr: &[Value], out: &mut Vec<String>| {
        for item in arr {
            if let Some(s) = item.as_str() {
                let s = s.trim_start_matches(['u', 'g']);
                if !s.is_empty() {
                    out.push(s.to_string());
                }
            } else if let Some(obj) = item.as_object() {
                for k in ["thread_id", "threadId", "id", "toid", "grid"] {
                    if let Some(s) = obj.get(k).and_then(|x| x.as_str()) {
                        let s = s.trim_start_matches(['u', 'g']);
                        if !s.is_empty() {
                            out.push(s.to_string());
                            break;
                        }
                    } else if let Some(n) = obj.get(k).and_then(|x| x.as_i64()) {
                        out.push(n.to_string());
                        break;
                    }
                }
            }
        }
    };
    for k in keys {
        if let Some(arr) = v.get(*k).and_then(|x| x.as_array()) {
            collect_arr(arr, &mut out);
        }
        if let Some(arr) = v.pointer(&format!("/data/{k}")).and_then(|x| x.as_array()) {
            collect_arr(arr, &mut out);
        }
    }
    if let Some(arr) = v.as_array() {
        collect_arr(arr, &mut out);
    }
    out
}

pub(crate) fn thread_from_value(v: &Value, pin_ids: &[String], mute_ids: &[String]) -> Thread {
    let id = str_of(v, "id");
    let group = bool_of(v, "group");
    let prefix = if group { "g" } else { "u" };
    let prefixed = format!("{prefix}{id}");
    let pin_order = pin_ids.iter().position(|p| p == &id || p == &prefixed);
    let member_avatars: Vec<String> = v
        .get("memberAvatars")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::trim))
                .filter(|s| !s.is_empty() && !s.ends_with("/default"))
                .take(4)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let raw_last = str_of(v, "last");
    let last = if zalo_content::text::is_e2ee_ciphertext(&raw_last) {
        zalo_content::text::E2EE_PLACEHOLDER_VI.to_string()
    } else {
        raw_last
    };
    Thread {
        pinned: pin_order.is_some() || bool_of(v, "pinned"),
        pin_order,
        muted: bool_of(v, "muted") || mute_ids.iter().any(|m| m == &id),
        hidden: bool_of(v, "hidden"),
        archived: bool_of(v, "archived"),
        last_mine: bool_of(v, "lastMine"),
        last_sender: str_of(v, "lastSender"),
        label_ids: Vec::new(),
        last_ts: num_of(v, "lastTs"),
        unread: num_of(v, "unread"),
        pin_protected: false,
        avatar: str_of(v, "avatar"),
        group,
        oa: bool_of(v, "oa"),
        member: num_of(v, "member"),
        cloud: bool_of(v, "cloud"),
        is_friend: bool_of(v, "isFriend"),
        member_avatars,
        derived: bool_of(v, "derived"),
        presence: str_of(v, "presence"),
        last,
        name: str_of(v, "name"),
        id,
        last_reaction: None,
        unread_mention: bool_of(v, "unreadMention"),
    }
}

pub(crate) fn sort_threads(list: &mut [Thread]) {
    list.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| {
                if a.pinned && b.pinned {
                    a.pin_order
                        .unwrap_or(usize::MAX)
                        .cmp(&b.pin_order.unwrap_or(usize::MAX))
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then(a.hidden.cmp(&b.hidden))
            .then(b.last_ts.cmp(&a.last_ts))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
}
