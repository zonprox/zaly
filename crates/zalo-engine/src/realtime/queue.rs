//! WebSocket queue subscription (`qCmds`/`ctrl_qCmds`) and multi-page cursor pagination.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use zalo_protocol::ws::WsConnection;

use crate::context::EngineContext;

const MAX_QUEUE_PAGES: u32 = 200;
pub(crate) const MAX_OPEN_QUEUES: usize = 64;
pub(crate) const MAX_PENDING_QUEUES: usize = 256;

#[derive(Clone, Debug)]
pub(crate) struct QueueReq {
    pub(crate) cmd: u16,
    pub(crate) sub: u8,
    pub(crate) page: u32,
    pub(crate) last_id: String,
    pub(crate) pre_ids: Vec<String>,
}

pub(crate) fn id_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn insert_pending_bounded(pending: &mut HashMap<String, QueueReq>, req_id: String, req: QueueReq) {
    if !pending.contains_key(&req_id) && pending.len() >= MAX_PENDING_QUEUES {
        if let Some(evict_key) = pending.keys().next().cloned() {
            pending.remove(&evict_key);
        } else {
            return;
        }
    }
    pending.insert(req_id, req);
}

pub(crate) fn register_pending_queue(
    pending: &mut HashMap<String, QueueReq>,
    cmd: u16,
    sub: u8,
    body: &str,
) {
    if !((500..=599).contains(&cmd) || matches!(cmd, 610 | 611)) {
        return;
    }
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return;
    };
    let req_id = id_str(v.get("reqId").or_else(|| v.pointer("/data/reqId")));
    if req_id.is_empty() {
        return;
    }
    let last_id = {
        let lid = id_str(v.get("lastId").or_else(|| v.pointer("/data/lastId")));
        if lid.is_empty() { "0".to_string() } else { lid }
    };
    insert_pending_bounded(
        pending,
        req_id,
        QueueReq {
            cmd,
            sub,
            page: 0,
            last_id,
            pre_ids: Vec::new(),
        },
    );
}

pub(crate) struct BoundedQueues {
    pub(crate) queues: Vec<(u16, u8, String)>,
    pub(crate) oa_queues: Vec<(u16, u8)>,
}

pub(crate) fn collect_bounded_queues(v: &Value) -> BoundedQueues {
    let mut list: Vec<(u16, u8, String)> = Vec::new();
    let mut seen: HashSet<(u16, u8)> = HashSet::new();
    let mut oa_queues: Vec<(u16, u8)> = Vec::new();
    'outer: for key in ["/data/qCmds", "/data/ctrl_qCmds"] {
        if let Some(arr) = v.pointer(key).and_then(|x| x.as_array()) {
            for q in arr {
                if list.len() >= MAX_OPEN_QUEUES {
                    break 'outer;
                }
                let cmd = q.get("cmd").and_then(|x| x.as_u64()).unwrap_or(0);
                let sub = q.get("subCmd").and_then(|x| x.as_u64()).unwrap_or(0);
                let Ok(cmd) = u16::try_from(cmd) else {
                    continue;
                };
                let Ok(sub) = u8::try_from(sub) else {
                    continue;
                };
                if cmd == 0 || !seen.insert((cmd, sub)) {
                    continue;
                }
                let name = q
                    .get("queueName")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                list.push((cmd, sub, name));
                if (512..=529).contains(&cmd) && !oa_queues.contains(&(cmd, sub)) {
                    oa_queues.push((cmd, sub));
                }
            }
        }
    }
    BoundedQueues {
        queues: list,
        oa_queues,
    }
}

pub(crate) fn collect_queues_for_open(v: &Value, is_reconnect: bool) -> BoundedQueues {
    let mut bq = collect_bounded_queues(v);
    if is_reconnect {
        for &(cmd, sub, name) in &[(510u16, 1u8, "offline_1v1"), (511u16, 1u8, "offline_group")] {
            if bq.queues.len() >= MAX_OPEN_QUEUES {
                break;
            }
            if !bq.queues.iter().any(|(c, s, _)| *c == cmd && *s == sub) {
                bq.queues.push((cmd, sub, name.to_string()));
            }
        }
    }
    bq
}

pub(crate) async fn open_queues(
    ctx: &EngineContext,
    conn: &mut WsConnection,
    v: &Value,
    nreq: &mut u32,
    pending: &mut HashMap<String, QueueReq>,
    is_reconnect: bool,
) -> Result<(), String> {
    let BoundedQueues {
        queues: list,
        oa_queues,
    } = collect_queues_for_open(v, is_reconnect);
    ctx.set_oa_ws_queues(oa_queues);
    ctx.set_ws_queue_subs(list.iter().map(|(c, s, _)| (*c, *s)).collect());
    for (cmd, sub, name) in list {
        let req_id = format!("req_{}", *nreq);
        *nreq += 1;
        let body = json!({
            "first": true,
            "reqId": req_id,
            "lastId": "0",
            "preIds": [],
        });
        if (500..=599).contains(&cmd) || matches!(cmd, 610 | 611) {
            insert_pending_bounded(
                pending,
                req_id,
                QueueReq {
                    cmd,
                    sub,
                    page: 0,
                    last_id: "0".to_string(),
                    pre_ids: Vec::new(),
                },
            );
        }
        conn.send_cmd(cmd, sub, &body.to_string())
            .await
            .map_err(|e| {
                tracing::warn!("[live] failed to open queue {name} cmd={cmd} sub={sub}: {e}");
                e.to_string()
            })?;
        tracing::debug!("[live] opened queue {name} cmd={cmd} sub={sub}");
    }
    Ok(())
}

pub(crate) fn next_queue_page(
    pending: &mut HashMap<String, QueueReq>,
    v: &Value,
    nreq: &mut u32,
) -> Option<(u16, u8, String)> {
    let data = v.get("data")?;
    let req_id = id_str(data.get("reqId").or_else(|| v.get("reqId")));
    if req_id.is_empty() {
        return None;
    }
    let prev = pending.remove(&req_id)?;
    let has_more = match data.get("more") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => matches!(s.trim(), "1" | "true"),
        _ => false,
    };
    if !has_more || prev.page >= MAX_QUEUE_PAGES {
        return None;
    }
    let last_action_id = id_str(data.get("lastActionId").or_else(|| data.get("lastId")));
    if last_action_id.is_empty() || last_action_id == "0" || last_action_id == prev.last_id {
        return None;
    }
    let next_req_id = format!("req_{}", *nreq);
    *nreq += 1;
    let mut pre_ids = prev.pre_ids;
    if !prev.last_id.is_empty()
        && prev.last_id != "0"
        && !pre_ids.iter().any(|x| x == &prev.last_id)
    {
        pre_ids.push(prev.last_id);
        if pre_ids.len() > 4 {
            let drain_n = pre_ids.len() - 4;
            pre_ids.drain(..drain_n);
        }
    }
    let body = json!({
        "first": false,
        "reqId": next_req_id,
        "lastId": last_action_id,
        "preIds": pre_ids,
    })
    .to_string();
    insert_pending_bounded(
        pending,
        next_req_id,
        QueueReq {
            cmd: prev.cmd,
            sub: prev.sub,
            page: prev.page + 1,
            last_id: last_action_id,
            pre_ids,
        },
    );
    Some((prev.cmd, prev.sub, body))
}
