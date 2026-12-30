//! Internal mappers for polls, poll events, reminders, and to-do items.

use serde_json::Value;
use zalo_domain::model::productivity::{PollInfo, PollOption};

use super::{StrNonEmpty, bool_of, num_of, str_of};

pub(crate) fn poll_apply_vote(poll: &mut PollInfo, ids: &[i64]) {
    for o in poll.options.iter_mut() {
        let want = ids.contains(&o.id);
        if o.voted != want {
            o.voted = want;
            if want {
                o.votes = o.votes.saturating_add(1);
            } else {
                o.votes = o.votes.saturating_sub(1).max(0);
            }
        }
    }
    poll.total_votes = poll
        .options
        .iter()
        .fold(0i64, |acc, o| acc.saturating_add(o.votes));
}

pub(crate) fn parse_poll_value(v: &Value) -> Option<PollInfo> {
    let inner = v
        .get("params")
        .and_then(|x| x.as_str())
        .and_then(|s| serde_json::from_str::<Value>(s).ok());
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
        .unwrap_or(v);
    let poll_id = num_of(root, "poll_id")
        .max(num_of(root, "pollId"))
        .max(num_of(root, "id"));
    let question = str_of(root, "question")
        .non_empty()
        .or_else(|| str_of(root, "title").non_empty())
        .unwrap_or_default();
    if poll_id <= 0 && question.is_empty() {
        return None;
    }
    let opts_raw = root
        .get("options")
        .or_else(|| root.get("option_list"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut options = Vec::new();
    let mut sum_votes = 0i64;
    for (idx, o) in opts_raw.iter().enumerate() {
        let oid = num_of(o, "option_id")
            .max(num_of(o, "optionId"))
            .max(num_of(o, "id"));
        let oid = if oid > 0 { oid } else { (idx + 1) as i64 };
        let content = str_of(o, "content")
            .non_empty()
            .or_else(|| str_of(o, "title").non_empty())
            .or_else(|| o.as_str().map(str::to_string))
            .unwrap_or_default();
        if content.is_empty() {
            continue;
        }
        let voters: Vec<String> = o
            .get("voters")
            .and_then(Value::as_array)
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
        let votes = num_of(o, "votes")
            .max(num_of(o, "vote_count"))
            .max(voters.len() as i64)
            .max(0);
        sum_votes = sum_votes.saturating_add(votes);
        options.push(PollOption {
            id: oid,
            content,
            votes,
            voted: bool_of(o, "voted"),
            voters,
        });
    }
    let total_votes = num_of(root, "total_vote")
        .max(num_of(root, "totalVote"))
        .max(sum_votes);
    Some(PollInfo {
        poll_id,
        question,
        options,
        allow_multi: bool_of(root, "allow_multi_choices") || bool_of(root, "allowMultiChoices"),
        allow_add: bool_of(root, "allow_add_new_option") || bool_of(root, "allowAddNewOption"),
        is_anonymous: bool_of(root, "is_anonymous") || bool_of(root, "isAnonymous"),
        closed: bool_of(root, "is_closed")
            || bool_of(root, "isClosed")
            || num_of(root, "status") == 2,
        total_votes,
        expired_time: num_of(root, "expired_time").max(num_of(root, "expiredTime")),
    })
}
