//! Test-only JSON fixture adapters for [`super::message`] unit tests.

use std::collections::BTreeMap;

use serde_json::Value;
use zalo_domain::model::message::{HiddenMsgItem, Message};
use zalo_domain::ports::storage::{ModerationMessageRow, StoredHistoryRow};

use super::message::{
    hidden_msg_item_from_row, message_from_history_row, parse_reactions_json_value,
};
use super::{bool_of, num_of, str_of};

pub(crate) fn message_from_row(v: &Value) -> Message {
    let reactions = v
        .get("reactions")
        .map(parse_reactions_json_value)
        .unwrap_or_default();
    let reaction_users: BTreeMap<String, String> = v
        .get("reaction_users")
        .and_then(|x| x.as_object())
        .map(|obj| {
            obj.iter()
                .filter_map(|(uid, name)| Some((uid.clone(), name.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default();
    let row = StoredHistoryRow {
        from: str_of(v, "from"),
        text: str_of(v, "text"),
        sender: str_of(v, "sender"),
        sender_uid: str_of(v, "senderUid"),
        ts: num_of(v, "ts"),
        msg_type: str_of(v, "msg_type"),
        content: str_of(v, "content"),
        msg_id: str_of(v, "msgId"),
        cli_msg_id: str_of(v, "cliMsgId"),
        starred: bool_of(v, "starred"),
        reactions,
        reaction_users,
        hidden: bool_of(v, "hidden"),
        seen: Some(bool_of(v, "seen") || bool_of(v, "is_seen")),
        delivered: Some(bool_of(v, "delivered")),
    };
    message_from_history_row(&row)
}

pub(crate) fn parse_hidden_msg_item(v: &Value) -> Option<HiddenMsgItem> {
    let msg_id = {
        let a = str_of(v, "msg_id");
        if !a.is_empty() { a } else { str_of(v, "msgId") }
    };
    let cli_msg_id = {
        let a = str_of(v, "cli_msg_id");
        if !a.is_empty() {
            a
        } else {
            str_of(v, "cliMsgId")
        }
    };
    hidden_msg_item_from_row(ModerationMessageRow {
        thread_id: str_of(v, "thread_id"),
        thread_name: str_of(v, "thread_name"),
        mine: bool_of(v, "mine") || str_of(v, "from") == "me",
        sender: str_of(v, "sender"),
        text: str_of(v, "text"),
        ts: num_of(v, "ts"),
        msg_id,
        cli_msg_id,
        hidden: bool_of(v, "hidden"),
        trashed: bool_of(v, "trashed"),
        recalled: bool_of(v, "recalled"),
        msg_type: str_of(v, "msg_type"),
        content: str_of(v, "content"),
    })
}
