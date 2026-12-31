//! Thread-scoped realtime message, delete, recall, and structured action dispatch.

use std::time::Duration;

use serde_json::Value;
use zalo_domain::events::DomainEvent;
use zalo_storage::{CacheMessage, ConversationLastUpdate};

use super::queue::id_str;
use crate::context::EngineContext;
use crate::media::capture_worker::{CaptureJob, enqueue_anti_recall_capture};
use crate::messaging::helpers::{
    content_hints_oa, content_value_text, decode_action_text, deleted_ids_from_content,
    embed_meta_in_content_typed, embed_oa_extras_in_content, extract_mentions_from_msg,
    is_plain_text_msg_type, media_label, normalize_group_id, parse_jsonish,
    recalled_ids_from_content, should_decode_text,
};

const ACTION_EVENT_COALESCE: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, PartialEq, Eq)]
enum MsgBucket {
    Normal,
    Group,
    Page,
}

fn structured_action_name(m: &Value, msg_type: &str, content_json: &str) -> Option<String> {
    if let Some(act) = m
        .get("content")
        .and_then(|c| c.as_object())
        .and_then(|obj| obj.get("action"))
        .and_then(|v| v.as_str())
    {
        return Some(act.to_string());
    }
    if !is_plain_text_msg_type(msg_type) {
        return parse_jsonish(content_json)
            .and_then(|v| v.get("action").and_then(|x| x.as_str()).map(str::to_string));
    }
    None
}

fn is_group_setting_or_admin_msg(
    msg_type: &str,
    structured_action: Option<&str>,
    content_json: &str,
    lower_text: &str,
) -> bool {
    if is_plain_text_msg_type(msg_type) {
        return false;
    }
    let mt_low = msg_type.to_ascii_lowercase();
    let act_low = structured_action.unwrap_or("").to_ascii_lowercase();
    if act_low.contains("group.setting")
        || act_low.contains("group.lock")
        || act_low.contains("group.admin")
        || act_low.contains("group.block")
        || act_low.contains("group.owner")
    {
        return true;
    }
    if mt_low == "group.event" || act_low == "group.event" || act_low == "msginfo.actionlist" {
        let content_low = content_json.to_ascii_lowercase();
        let keywords = [
            "locksendmsg",
            "lock_send_msg",
            "group_setting",
            "group.setting",
            "group.lock",
            "group.admin",
            "group.block",
            "update_setting",
            "change_setting",
            "add_admin",
            "remove_admin",
            "change_owner",
            "setting",
            "admin",
            "owner",
            "trưởng nhóm",
            "phó nhóm",
            "quyền gửi",
            "cài đặt nhóm",
        ];
        return keywords
            .iter()
            .any(|k| content_low.contains(k) || lower_text.contains(k));
    }
    false
}

pub(super) fn dispatch_messages(
    ctx: &EngineContext,
    data: &Value,
    effective_me_uid: &str,
    is_me: &dyn Fn(&str) -> bool,
    is_replay: bool,
) {
    let u1: Vec<&Value> = data
        .get("msgs")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let u2: Vec<&Value> = data
        .get("groupMsgs")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let mut u3: Vec<&Value> = Vec::new();
    for oa_key in ["pageMsgs", "oaMsgs", "znsMsgs", "officialMsgs"] {
        if let Some(arr) = data.get(oa_key).and_then(|x| x.as_array()) {
            u3.extend(arr.iter());
        }
    }
    for (m, bucket) in u1
        .into_iter()
        .map(|m| (m, MsgBucket::Normal))
        .chain(u2.into_iter().map(|m| (m, MsgBucket::Group)))
        .chain(u3.into_iter().map(|m| (m, MsgBucket::Page)))
    {
        let force_group = bucket == MsgBucket::Group;
        let force_oa = bucket == MsgBucket::Page;
        let s = |k: &str| id_str(m.get(k));
        let from = {
            let f = s("uidFrom");
            if !f.is_empty() {
                f
            } else if force_oa {
                let oa = s("oaId");
                if !oa.is_empty() { oa } else { s("pageId") }
            } else {
                String::new()
            }
        };
        let to = s("idTo");
        let msg_type = s("msgType");
        let mentions_val = extract_mentions_from_msg(m);
        let content_json = embed_oa_extras_in_content(
            embed_meta_in_content_typed(
                &msg_type,
                m.get("content"),
                m.get("quote"),
                m.get("propertyExt"),
                mentions_val.as_ref(),
            ),
            m,
        );
        if msg_type == "chat.delete" {
            let ids = deleted_ids_from_content(&content_json);
            if !ids.is_empty() {
                let del_key = s("msgKey");
                let from_is_me = is_me(&from);
                let mut delete_thread =
                    if del_key.starts_with("group/") || (!to.is_empty() && ctx.is_group(&to)) {
                        normalize_group_id(if del_key.is_empty() { &to } else { &del_key })
                    } else if from_is_me {
                        to.clone()
                    } else {
                        from.clone()
                    };
                if from_is_me
                    && (delete_thread.is_empty()
                        || delete_thread == "0"
                        || (!effective_me_uid.is_empty() && delete_thread == effective_me_uid))
                    && let Some(dest) = delete_target_thread_from_content(&content_json)
                {
                    delete_thread = dest;
                }
                if !delete_thread.is_empty() && delete_thread != "0" {
                    ctx.db.delete_messages_in_thread(&delete_thread, &ids);
                    ctx.msg_caches.invalidate_thread_msg_cache(&delete_thread);
                    ctx.emit(DomainEvent::MessageDeleted {
                        thread_id: delete_thread,
                        ids,
                    });
                }
            }
            continue;
        }
        if msg_type == "chat.undo" {
            let ids = recalled_ids_from_content(&content_json);
            let undo_key = s("msgKey");
            let mine = is_me(&from);
            let recall_thread =
                if undo_key.starts_with("group/") || (!to.is_empty() && ctx.is_group(&to)) {
                    normalize_group_id(if undo_key.is_empty() { &to } else { &undo_key })
                } else if mine {
                    to.clone()
                } else {
                    from.clone()
                };
            if !ids.is_empty() && !recall_thread.is_empty() && recall_thread != "0" {
                let expected_dir = if mine { Some("me") } else { Some("them") };
                let expected_uid = if mine {
                    (!effective_me_uid.is_empty()).then_some(effective_me_uid)
                } else if !from.is_empty() && from != "0" {
                    Some(from.as_str())
                } else {
                    None
                };
                let updated = ctx.db.recall_messages_in_thread(
                    &recall_thread,
                    &ids,
                    expected_uid,
                    expected_dir,
                );
                if updated == 0 {
                    let mid_first = ids.first().map(String::as_str);
                    let cid_second = ids.get(1).map(String::as_str);
                    let target_is_own_from_remote = !mine
                        && ctx.db.is_self_message_in_thread(
                            &recall_thread,
                            mid_first.unwrap_or(""),
                            cid_second.unwrap_or(""),
                        );
                    if !target_is_own_from_remote {
                        let ts = s("ts").parse::<i64>().unwrap_or(0);
                        let sender = s("dName");
                        let sender_uid = if mine {
                            effective_me_uid.to_string()
                        } else {
                            from.clone()
                        };
                        ctx.db.cache_message(&CacheMessage {
                            thread_id: &recall_thread,
                            direction: if mine { "me" } else { "them" },
                            sender: &sender,
                            sender_uid: &sender_uid,
                            text: "Tin nhắn đã được thu hồi",
                            ts,
                            msg_id: mid_first,
                            cli_msg_id: cid_second,
                            msg_type: "chat.undo",
                            content: r#"{"recalled":true}"#,
                        });
                    }
                }
                ctx.msg_caches.invalidate_thread_msg_cache(&recall_thread);
                let is_latest = ctx
                    .db
                    .latest_previews_batch(std::slice::from_ref(&recall_thread))
                    .get(&recall_thread)
                    .is_some_and(|(mt, _, _, _, _)| mt == "chat.undo");
                ctx.emit(DomainEvent::MessageRecalled {
                    thread_id: recall_thread,
                    ids,
                    is_latest,
                });
            }
            continue;
        }
        if from.is_empty() && to.is_empty() {
            continue;
        }
        let mine = is_me(&from);
        let msg_key = s("msgKey");
        let is_group_push = !force_oa
            && (force_group
                || msg_key.starts_with("group/")
                || (!to.is_empty() && ctx.is_group(&to)));
        let thread = if is_group_push {
            normalize_group_id(if msg_key.is_empty() { &to } else { &msg_key })
        } else if force_oa {
            if let Some(stripped) = msg_key
                .strip_prefix("oa/")
                .or_else(|| msg_key.strip_prefix("page/"))
                .or_else(|| msg_key.strip_prefix("oneone/"))
            {
                stripped.trim().to_string()
            } else if mine {
                to.clone()
            } else if !from.is_empty() && from != "0" {
                from.clone()
            } else {
                to.clone()
            }
        } else if mine {
            to.clone()
        } else {
            from.clone()
        };
        if thread.is_empty() || thread == "0" {
            continue;
        }
        let ts = s("ts").parse::<i64>().unwrap_or(0);
        if ts > 0
            && let Ok(Some(cutoff)) = ctx.db.get_deleted_thread_cutoff(&thread)
            && ts <= cutoff
        {
            continue;
        }
        if is_group_push {
            ctx.db.remember_conversation(&thread, "", "", "group");
            ctx.db.merge_group_ids(std::slice::from_ref(&thread));
        }
        let mut text = content_value_text(m.get("content"), &msg_type);
        if text.is_empty() {
            text = media_label(&msg_type).to_string();
        }
        let plain_string_or_null = is_plain_text_msg_type(&msg_type)
            && matches!(
                m.get("content"),
                None | Some(Value::Null) | Some(Value::String(_))
            );
        if !plain_string_or_null
            && should_decode_text(&msg_type, &content_json, &text)
            && let Some(decoded) = decode_action_text(&msg_type, &content_json, &text)
            && !decoded.trim().is_empty()
        {
            text = decoded;
        }
        if text.trim().is_empty() {
            text = media_label(&msg_type).to_string();
        }
        let msg_id = s("msgId");
        let cli_msg_id = s("cliMsgId");
        let raw_dname = s("dName");
        let person = if mine {
            effective_me_uid.to_string()
        } else {
            from.clone()
        };
        if !raw_dname.is_empty() && !person.is_empty() && person != "0" {
            ctx.db.remember_user(&person, &raw_dname);
        }
        let sender = if mine || !raw_dname.is_empty() {
            raw_dname
        } else if !from.is_empty() && from != "0" {
            ctx.db
                .user_names()
                .get(&from)
                .filter(|n| !n.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| from.clone())
        } else {
            String::new()
        };
        let lower_text = text.to_lowercase();
        let structured_action = structured_action_name(m, &msg_type, &content_json);
        let is_structured_action = structured_action.as_deref() == Some("msginfo.actionlist");
        if (msg_type.contains("friend")
            || (is_structured_action
                && (lower_text.contains("đã trở thành bạn bè")
                    || lower_text.contains("đồng ý kết bạn")
                    || lower_text.contains("đã kết bạn"))))
            && ctx.friends_event_allowed(ACTION_EVENT_COALESCE)
        {
            ctx.emit(DomainEvent::FriendsChanged {
                source: "msg".to_string(),
                thread_id: Some(thread.clone()),
            });
        }
        let pin_action = is_structured_action
            && (lower_text.contains("ghim") || lower_text.contains("pin"))
            && ctx.pin_event_allowed(&thread, ACTION_EVENT_COALESCE);
        let group_info_invalidated = is_group_push
            && is_group_setting_or_admin_msg(
                &msg_type,
                structured_action.as_deref(),
                &content_json,
                &lower_text,
            )
            && ctx.group_info_invalidation_allowed(&thread, ACTION_EVENT_COALESCE);
        let mid_opt = if msg_id.is_empty() {
            None
        } else {
            Some(msg_id.as_str())
        };
        let cid_opt = if cli_msg_id.is_empty() {
            None
        } else {
            Some(cli_msg_id.as_str())
        };
        let sender_uid = if mine {
            effective_me_uid.to_string()
        } else {
            from.clone()
        };
        if ts > 0 {
            ctx.calibrate_server_clock(ts);
        }
        let inserted = ctx.db.cache_message(&CacheMessage {
            thread_id: &thread,
            direction: if mine { "me" } else { "them" },
            sender: &sender,
            sender_uid: &sender_uid,
            text: &text,
            ts,
            msg_id: mid_opt,
            cli_msg_id: cid_opt,
            msg_type: &msg_type,
            content: &content_json,
        });
        if inserted {
            let cap_id = if !msg_id.is_empty() {
                msg_id.clone()
            } else {
                cli_msg_id.clone()
            };
            enqueue_anti_recall_capture(
                ctx,
                CaptureJob {
                    thread_id: thread.clone(),
                    msg_id: cap_id,
                    msg_type: msg_type.clone(),
                    content_json: content_json.clone(),
                    pin_immediately: false,
                },
            );
        }
        if msg_type != "chat.delete"
            && !ctx.db.is_message_deleted(&thread, mid_opt, cid_opt, ts)
            && !ctx
                .db
                .is_message_trashed_or_hidden(&thread, mid_opt, cid_opt, ts)
        {
            let already_recalled =
                !inserted && ctx.db.is_message_recalled(&thread, mid_opt, cid_opt);
            let (eff_label, eff_type): (String, &str) = if already_recalled {
                ("Tin nhắn đã được thu hồi".to_string(), "chat.undo")
            } else if zalo_content::text::is_e2ee_ciphertext(&text) {
                (
                    zalo_content::text::E2EE_PLACEHOLDER_VI.to_string(),
                    msg_type.as_str(),
                )
            } else {
                (text.chars().take(120).collect(), msg_type.as_str())
            };
            ctx.db.update_conversation_last(ConversationLastUpdate {
                id: &thread,
                conv_type: "",
                text: &eff_label,
                msg_type: eff_type,
                ts,
                msg_id: &msg_id,
                cli_msg_id: &cli_msg_id,
            });
            if force_oa || content_hints_oa(&msg_type, &content_json) {
                ctx.db.hint_oa_if_unknown(&thread);
                let oa_av = ["oaAvatar", "oa_avatar", "senderAvatar", "avatar"]
                    .iter()
                    .find_map(|k| {
                        m.get(*k)
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|u| u.starts_with("https://"))
                    })
                    .unwrap_or("");
                if !oa_av.is_empty() {
                    ctx.db.remember_conversation(&thread, &sender, oa_av, "oa");
                }
            }
        }
        if mine {
            ctx.db.mark_thread_read(&thread);
            if !is_group_push && !force_oa && thread != effective_me_uid {
                let _ = ctx.db.mark_stranger_replied(&thread);
            }
        }
        if !inserted {
            // Even when the message already existed optimistically, propagate server-echo
            // timestamps for our own outbound messages so live chat corrects clock drift.
            if mine && ts > 0 && mid_opt.is_some() {
                let (is_hidden, is_muted) = ctx.db.thread_hidden_muted_flags(&thread);
                ctx.emit(DomainEvent::MessageReceived {
                    thread_id: thread.clone(),
                    from_me: true,
                    sender,
                    sender_uid,
                    text,
                    ts,
                    msg_type,
                    content_raw: content_json,
                    msg_id,
                    cli_msg_id,
                    is_group: is_group_push,
                    is_hidden,
                    is_muted,
                    is_replay,
                });
            }
            if group_info_invalidated {
                ctx.emit(DomainEvent::GroupInfoInvalidated { group_id: thread });
            }
            continue;
        }
        if !mine {
            ctx.db.bump_unread_with_msg_id(&thread, ts, mid_opt);
        }
        let (is_hidden, is_muted) = ctx.db.thread_hidden_muted_flags(&thread);
        let emit_sender = if mine {
            sender
        } else {
            ctx.resolve_display_name(&sender_uid, &sender)
        };
        ctx.emit(DomainEvent::MessageReceived {
            thread_id: thread.clone(),
            from_me: mine,
            sender: emit_sender,
            sender_uid,
            text,
            ts,
            msg_type,
            content_raw: content_json,
            msg_id,
            cli_msg_id,
            is_group: is_group_push,
            is_hidden,
            is_muted,
            is_replay,
        });
        if pin_action {
            ctx.emit(DomainEvent::PinUpdated {
                thread_id: thread.clone(),
            });
        }
        if group_info_invalidated {
            ctx.emit(DomainEvent::GroupInfoInvalidated { group_id: thread });
        }
    }
}

fn delete_target_thread_from_content(content: &str) -> Option<String> {
    let root = parse_jsonish(content)?;
    let arr = root.as_array()?;
    for item in arr {
        for key in ["destId", "uidTo"] {
            let s = id_str(item.get(key));
            if !s.is_empty() && s != "0" {
                return Some(s);
            }
        }
    }
    None
}

pub(crate) fn extract_quoted(raw: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let i = raw.find(&pat)? + pat.len();
    let rest = &raw[i..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}
