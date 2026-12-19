//! Group polls: creation, details, voting, option additions, locking, and local history logs.

use std::collections::HashMap;

use serde_json::{Value, json};
use zalo_domain::model::productivity::{PollEvent, PollEventKind, PollHistoryEntry, PollInfo};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use crate::context::EngineContext;
use crate::messaging::helpers::normalize_group_id;
use crate::messaging::send::check_zalo_ec;
use crate::wire_mappers::poll::{parse_poll_value, poll_apply_vote};
use crate::wire_mappers::{StrNonEmpty, num_of, str_of};

/// Parameters for creating a group poll without exceeding argument-count limits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CreatePollRequest {
    pub group_id: String,
    pub question: String,
    pub options: Vec<String>,
    pub allow_multi: bool,
    pub allow_add: bool,
    pub hide_preview: bool,
    pub is_anonymous: bool,
    pub expired_time: i64,
}

pub(crate) fn apply_vote(poll: &mut PollInfo, ids: &[i64]) {
    poll_apply_vote(poll, ids);
}

pub(crate) async fn create(
    ctx: &EngineContext,
    req: CreatePollRequest,
) -> Result<PollInfo, String> {
    let gid = normalize_group_id(&req.group_id);
    let q = req.question.trim();
    let opts: Vec<String> = req
        .options
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if gid.is_empty() || q.is_empty() || opts.len() < 2 {
        return Err("poll requires a question and at least 2 options".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host =
        zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_poll", "group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let payload = json!({
        "group_id": gid,
        "question": q,
        "options": opts,
        "allow_multi_choices": req.allow_multi,
        "allow_add_new_option": req.allow_add,
        "hide_vote_preview": req.hide_preview,
        "is_anonymous": req.is_anonymous,
        "poll_type": 0,
        "expired_time": req.expired_time.max(0),
        "pinAct": 0,
        "src": 1,
        "imei": parts.imei,
    });
    let resp = zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/poll/create",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    check_zalo_ec(&resp, "create poll")?;
    let val = resp.get("data").cloned().unwrap_or(resp);
    Ok(parse_poll_value(&val).unwrap_or(PollInfo {
        question: q.to_string(),
        ..Default::default()
    }))
}

pub(crate) async fn detail(ctx: &EngineContext, poll_id: i64) -> Result<PollInfo, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host =
        zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_poll", "group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/poll/detail",
        &json!({ "poll_id": poll_id, "imei": parts.imei }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    check_zalo_ec(&resp, "fetch poll detail")?;
    let val = resp.get("data").cloned().unwrap_or(resp);
    parse_poll_value(&val).ok_or_else(|| "failed to parse poll details".to_string())
}

pub(crate) async fn vote(
    ctx: &EngineContext,
    poll_id: i64,
    option_ids: &[i64],
) -> Result<Option<PollInfo>, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host =
        zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_poll", "group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/poll/vote",
        &json!({ "poll_id": poll_id, "option_ids": option_ids, "imei": parts.imei }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    check_zalo_ec(&resp, "vote poll")?;
    let val = resp.get("data").cloned().unwrap_or(resp);
    Ok(parse_poll_value(&val))
}

pub(crate) async fn add_option(
    ctx: &EngineContext,
    poll_id: i64,
    new_options: &[String],
    voted_option_ids: &[i64],
) -> Result<Option<PollInfo>, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host =
        zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_poll", "group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    // Zalo requires `new_options` to be a JSON string of an object array `{ content, voted }`.
    let opts: Vec<Value> = new_options
        .iter()
        .map(|content| json!({ "content": content, "voted": false }))
        .collect();
    let payload = json!({
        "poll_id": poll_id,
        "new_options": Value::Array(opts).to_string(),
        "voted_option_ids": voted_option_ids,
    });
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/poll/option/add",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    check_zalo_ec(&resp, "add poll option")?;
    let val = resp.get("data").cloned().unwrap_or(resp);
    Ok(parse_poll_value(&val))
}

pub(crate) async fn lock(ctx: &EngineContext, poll_id: i64) -> Result<(), String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host =
        zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_poll", "group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let resp = zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/poll/end",
        &json!({ "poll_id": poll_id, "imei": parts.imei }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    check_zalo_ec(&resp, "lock poll")?;
    Ok(())
}

/// Collect and merge historical group polls from persisted `group.poll` messages.
pub(crate) fn for_thread(ctx: &EngineContext, tid: &str) -> Vec<PollHistoryEntry> {
    let mut by_id: HashMap<i64, PollHistoryEntry> = HashMap::new();
    for (ts, content) in ctx.db.polls_for_thread(tid, 160) {
        let mut candidates: Vec<Value> = Vec::new();
        if let Ok(v) = serde_json::from_str::<Value>(&content) {
            let has_structured_poll_key = v.get("poll_detail").is_some()
                || v.get("pollDetail").is_some()
                || v.get("poll_id").is_some()
                || v.get("pollId").is_some();
            if has_structured_poll_key {
                candidates.push(v.clone());
            }
            if let Some(s) = v.get("params").and_then(|x| x.as_str())
                && let Ok(p) = serde_json::from_str::<Value>(s)
                && (p.get("pollId").is_some()
                    || p.get("poll_id").is_some()
                    || p.get("pollDetail").is_some()
                    || p.get("poll_detail").is_some())
            {
                candidates.push(p);
            } else if let Some(p) = v.get("params").filter(|x| x.is_object())
                && (p.get("pollId").is_some()
                    || p.get("poll_id").is_some()
                    || p.get("pollDetail").is_some()
                    || p.get("poll_detail").is_some())
            {
                candidates.push(p.clone());
            }
        }
        let mut picked: Option<PollInfo> = None;
        for c in candidates {
            if let Some(p) = parse_poll_value(&c)
                && p.poll_id > 0
            {
                let better = match &picked {
                    None => true,
                    Some(cur) => {
                        (!p.question.trim().is_empty() && cur.question.trim().is_empty())
                            || p.options.len() > cur.options.len()
                            || p.total_votes > cur.total_votes
                    }
                };
                if better {
                    picked = Some(p);
                }
            }
        }
        if let Some(p) = picked {
            by_id
                .entry(p.poll_id)
                .and_modify(|cur| {
                    if cur.poll.question.trim().is_empty() && !p.question.trim().is_empty() {
                        cur.poll.question = p.question.clone();
                    }
                    if p.options.len() > cur.poll.options.len() {
                        cur.poll.options = p.options.clone();
                    }
                    let sum_votes: i64 = cur
                        .poll
                        .options
                        .iter()
                        .fold(0i64, |acc, o| acc.saturating_add(o.votes));
                    cur.poll.total_votes = cur.poll.total_votes.max(p.total_votes).max(sum_votes);
                    cur.poll.allow_multi = cur.poll.allow_multi || p.allow_multi;
                    cur.poll.allow_add = cur.poll.allow_add || p.allow_add;
                    cur.poll.is_anonymous = cur.poll.is_anonymous || p.is_anonymous;
                    cur.poll.closed = cur.poll.closed || p.closed;
                    if cur.ts == 0 || (!p.question.trim().is_empty() && ts < cur.ts) {
                        cur.ts = ts;
                    }
                })
                .or_insert_with(|| {
                    let mut p = p;
                    let sum_votes: i64 = p
                        .options
                        .iter()
                        .fold(0i64, |acc, o| acc.saturating_add(o.votes));
                    p.total_votes = p.total_votes.max(sum_votes);
                    PollHistoryEntry { poll: p, ts }
                });
        }
    }
    let mut out: Vec<PollHistoryEntry> = by_id.into_values().collect();
    out.sort_by_key(|e| std::cmp::Reverse(e.ts));
    out.truncate(30);
    out
}

/// Extract poll activity log entries from persisted `group.poll` history messages.
pub(crate) fn events_for_thread(
    ctx: &EngineContext,
    tid: &str,
    poll_id: i64,
    limit: usize,
) -> Vec<PollEvent> {
    let mut out: Vec<PollEvent> = Vec::new();
    for (ts, content) in ctx.db.polls_for_thread(tid, 300) {
        let Ok(v) = serde_json::from_str::<Value>(&content) else {
            continue;
        };
        let Some(p) = v
            .get("params")
            .and_then(|x| x.as_str())
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
        else {
            continue;
        };
        if num_of(&p, "pollId").max(num_of(&p, "poll_id")) != poll_id {
            continue;
        }
        // Zalo wire template literal in `params.msg.vi`:
        let vi = p
            .get("msg")
            .and_then(|m| m.get("vi"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let kind = if vi.contains("tạo cuộc bình chọn") {
            PollEventKind::Create
        } else if vi.contains("đổi lựa chọn") {
            PollEventKind::Change
        } else if vi.contains("thêm lựa chọn") {
            PollEventKind::AddOption
        } else if vi.contains("tham gia cuộc bình chọn") {
            PollEventKind::Vote
        } else {
            continue;
        };
        out.push(PollEvent {
            ts,
            uid: p
                .get("uid")
                .and_then(Value::as_i64)
                .map(|n| n.to_string())
                .or_else(|| str_of(&p, "uid").non_empty())
                .unwrap_or_default(),
            d_name: str_of(&p, "dName").non_empty().unwrap_or_default(),
            kind,
            question: str_of(&p, "question"),
        });
    }
    out.sort_by_key(|e| std::cmp::Reverse(e.ts));
    out.truncate(limit);
    out
}
