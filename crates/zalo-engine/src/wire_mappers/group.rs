//! Internal mappers for group metadata, rosters, and group settings.

use std::collections::HashSet;

use serde_json::Value;
use zalo_domain::model::group::{GroupInfo, GroupMember, GroupSettings};
use zalo_domain::model::social::UserMini;

use super::{arr_of, bool_of, num_of, str_of};

pub(crate) fn looks_unresolved_uid_name(name: &str, uid: &str) -> bool {
    let t = name.trim();
    let u = uid.trim();
    if t.is_empty() || t == "?" || (!u.is_empty() && t == u) {
        return true;
    }
    let digits_only = t.len() >= 6 && t.bytes().all(|b| b.is_ascii_digit());
    let truncated_digits = t
        .strip_suffix('…')
        .or_else(|| t.strip_suffix("..."))
        .is_some_and(|stem| stem.len() >= 4 && stem.bytes().all(|b| b.is_ascii_digit()));
    let uid_prefix = t.starts_with("UID ")
        && !t[4..].trim().is_empty()
        && t[4..].trim().bytes().all(|b| b.is_ascii_digit());
    digits_only || truncated_digits || uid_prefix
}

pub(crate) fn group_info_from_json<F, S>(
    v: &Value,
    mut lookup_mini: F,
    mut seed_mini: S,
) -> GroupInfo
where
    F: FnMut(&str) -> Option<UserMini>,
    S: FnMut(&str, &str, &str, &str),
{
    let mut seen_uids = HashSet::new();
    let members: Vec<GroupMember> = arr_of(v, "members")
        .iter()
        .filter_map(|m| {
            let uid = str_of(m, "uid").trim().to_string();
            if uid.is_empty() || uid == "0" || !seen_uids.insert(uid.clone()) {
                return None;
            }
            let mut name = str_of(m, "name").trim().to_string();
            let mut avatar = str_of(m, "avatar").trim().to_string();
            let global = str_of(m, "global").trim().to_string();
            if (looks_unresolved_uid_name(&name, &uid) || avatar.is_empty())
                && let Some(mini) = lookup_mini(&uid)
                    .or_else(|| (!global.is_empty()).then(|| lookup_mini(&global)).flatten())
            {
                if looks_unresolved_uid_name(&name, &uid) && !mini.name.is_empty() {
                    name = mini.name;
                }
                if avatar.is_empty() && !mini.avatar.is_empty() {
                    avatar = mini.avatar;
                }
            }
            if name.is_empty() {
                name = uid.clone();
            }
            let gm = GroupMember {
                uid,
                name,
                avatar,
                global,
                admin: m.get("admin").and_then(|x| x.as_bool()).unwrap_or(false),
            };
            seed_mini(&gm.uid, &gm.global, &gm.name, &gm.avatar);
            Some(gm)
        })
        .collect();

    let creator_id = {
        let c = str_of(v, "creator_id");
        if !c.is_empty() {
            c
        } else {
            str_of(v, "creator")
        }
    };
    let admin_ids: Vec<String> = v
        .get("admin_ids")
        .or_else(|| v.get("admins"))
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| {
                    x.as_str()
                        .map(str::to_string)
                        .or_else(|| x.as_i64().map(|n| n.to_string()))
                })
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let member_avatars: Vec<String> = v
        .get("member_avatars")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::trim))
                .filter(|s| !s.is_empty() && !s.ends_with("/default"))
                .take(4)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_else(|| {
            members
                .iter()
                .map(|m| m.avatar.trim())
                .filter(|s| !s.is_empty() && !s.ends_with("/default"))
                .take(4)
                .map(str::to_string)
                .collect()
        });
    let s = v.get("setting").unwrap_or(&Value::Null);
    let settings = GroupSettings {
        block_name: bool_of(s, "blockName"),
        sign_admin_msg: bool_of(s, "signAdminMsg"),
        set_topic_only: bool_of(s, "setTopicOnly"),
        enable_msg_history: bool_of(s, "enableMsgHistory"),
        lock_create_post: bool_of(s, "lockCreatePost"),
        lock_create_poll: bool_of(s, "lockCreatePoll"),
        lock_send_msg: bool_of(s, "lockSendMsg"),
        join_appr: bool_of(s, "joinAppr"),
        add_member_only: bool_of(s, "addMemberOnly"),
        enable_link: bool_of(s, "enableLink"),
    };
    GroupInfo {
        id: str_of(v, "id"),
        name: str_of(v, "name"),
        avatar: str_of(v, "avatar"),
        total: num_of(v, "total"),
        creator_id,
        admin_ids,
        member_avatars,
        settings,
        members,
    }
}
