//! Group call HTTP signalling helpers and payload normalization.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use zalo_domain::model::call::VideoEffectsConfig;
use zalo_protocol::context::{PC_API_TYPE, PC_API_VERSION, PC_USER_AGENT, create_pc_context};
use zalo_protocol::voip::signalling::Signalling;

use crate::group::manager::{GroupManager, emit_terminal_ended, stop_media};
use crate::group::media_info::GroupMember;
use crate::group::ring::GroupRing;
use crate::group::sfu_media::GroupMediaConfig;
use crate::host::{RtcHost, SessionSnapshot};

pub(crate) fn collect_short_uids_from_response(data: &Value) -> Vec<String> {
    fn from_obj(obj: &Value, out: &mut Vec<String>) {
        if let Some(arr) = obj.get("toId").and_then(Value::as_array) {
            for v in arr {
                let s = match v {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => continue,
                };
                if (6..=10).contains(&s.len()) && !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        if let Some(map) = obj.get("noise").and_then(Value::as_object) {
            for v in map.values() {
                let s = match v {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => continue,
                };
                if (6..=10).contains(&s.len()) && !out.contains(&s) {
                    out.push(s);
                }
            }
        }
    }
    let mut out = Vec::new();
    for root in [Some(data), data.get("data"), data.get("params")] {
        let Some(v) = root else { continue };
        let obj = match v {
            Value::String(s) => serde_json::from_str::<Value>(s.trim()).unwrap_or(Value::Null),
            other => other.clone(),
        };
        if !obj.is_object() {
            continue;
        }
        from_obj(&obj, &mut out);
        for nested in ["params", "data"] {
            if let Some(inner) = obj.get(nested) {
                let inner_obj = match inner {
                    Value::String(s) => {
                        serde_json::from_str::<Value>(s.trim()).unwrap_or(Value::Null)
                    }
                    other => other.clone(),
                };
                if inner_obj.is_object() {
                    from_obj(&inner_obj, &mut out);
                }
            }
        }
    }
    out
}

pub(crate) fn find_u64_nested(v: &Value, keys: &[&str]) -> Option<u64> {
    for root in [Some(v), v.get("data"), v.get("params")] {
        let Some(x) = root else { continue };
        let obj = match x {
            Value::String(s) => serde_json::from_str::<Value>(s.trim()).unwrap_or(Value::Null),
            other => other.clone(),
        };
        if let Some(n) = top_u64(&obj, keys) {
            return Some(n);
        }
        for nested in ["params", "data"] {
            if let Some(inner) = obj.get(nested) {
                let inner_obj = match inner {
                    Value::String(s) => {
                        serde_json::from_str::<Value>(s.trim()).unwrap_or(Value::Null)
                    }
                    other => other.clone(),
                };
                if let Some(n) = top_u64(&inner_obj, keys) {
                    return Some(n);
                }
            }
        }
    }
    None
}

pub(crate) fn normalize_group_http_payload(op: u32, payload: &Value) -> Value {
    if !matches!(op, 12097 | 12098 | 12043 | 12044) {
        return payload.clone();
    }
    let mut out = payload.clone();
    if let Some(obj) = out.as_object_mut() {
        for (camel, lower) in [
            ("callState", "callstate"),
            ("audioState", "audiostate"),
            ("videoState", "videostate"),
        ] {
            if let Some(val) = obj.remove(camel) {
                obj.entry(lower.to_string()).or_insert(val);
            }
        }
    }
    out
}

pub(crate) fn top_u64(v: &Value, keys: &[&str]) -> Option<u64> {
    for k in keys {
        if let Some(x) = v.get(*k) {
            if let Some(n) = x.as_u64() {
                return Some(n);
            }
            if let Some(n) = x.as_str().and_then(|s| s.parse::<u64>().ok()) {
                return Some(n);
            }
        }
    }
    None
}

pub(crate) fn group_failed(data: &Value, allow_status_5: bool) -> bool {
    if data.get("__error").is_some() {
        return true;
    }
    for root in [Some(data), data.get("data"), data.get("params")] {
        let Some(v) = root else { continue };
        let obj = match v {
            Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
            other => other.clone(),
        };
        if !obj.is_object() {
            continue;
        }
        if let Some(err) = top_u64(&obj, &["error_code", "errorCode", "error"])
            && err != 0
        {
            return true;
        }
        if let Some(st) = top_u64(&obj, &["status"])
            && st != 0
            && !(allow_status_5 && st == 5)
        {
            return true;
        }
    }
    false
}

pub(crate) fn remap_partners_to_short(ring: &mut GroupRing) {
    if ring.noise_map.is_empty() {
        return;
    }
    let map: HashMap<String, String> = ring.noise_map.iter().cloned().collect();
    for m in ring.partners.iter_mut() {
        if let Some(short) = map.get(&m.id) {
            m.id = short.clone();
        }
    }
    ring.partner_ids = ring
        .partners
        .iter()
        .map(|m| m.id.clone())
        .filter(|id| !id.is_empty())
        .collect();
}

pub(crate) fn clear_pending_for_gen(
    host: &dyn RtcHost,
    mgr: &GroupManager,
    generation: u64,
    err: &str,
) {
    let mut ended_ids: Option<(String, String)> = None;
    if let Ok(mut st) = mgr.lock()
        && st.generation == generation
        && st.call.is_none()
    {
        stop_media(&mut st, &mgr.frames);
        st.cam_on = false;
        let old_ring = st.ring.take();
        let (cid, conv_id) = old_ring
            .as_ref()
            .map(|r| (r.call_id.clone(), r.effective_group_id().to_string()))
            .unwrap_or_default();
        st.phase = "ended".into();
        st.error = Some(err.to_string());
        st.generation = mgr.next_gen();
        ended_ids = Some((cid, conv_id));
    }
    if let Some((cid, conv_id)) = ended_ids {
        emit_terminal_ended(host, &cid, &conv_id, Some(err));
    }
}

pub(crate) async fn group_http(
    host: &dyn RtcHost,
    op: u32,
    payload: &Value,
) -> Result<Value, String> {
    let snap = host.session_snapshot()?;
    group_http_with_snapshot(&snap, op, payload).await
}

pub(crate) async fn group_http_with_snapshot(
    snap: &SessionSnapshot,
    op: u32,
    payload: &Value,
) -> Result<Value, String> {
    let path = match op {
        12043 => "/api/voicecall/group/join",
        12044 => "/api/voicecall/group/sharescreen",
        12097 => "/api/voicecall/group/ping",
        12098 => "/api/voicecall/group/broadcast",
        12433 => "/api/voicecall/group/requestcall",
        12434 => "/api/voicecall/group/request",
        12435 => "/api/voicecall/group/adduser",
        12436 => "/api/voicecall/group/answer",
        12437 => "/api/voicecall/group/cancel",
        12438 => "/api/voicecall/group/endcall",
        12439 => "/api/voicecall/group/ringring",
        12445 => "/api/voicecall/group/state",
        12446 => "/api/voicecall/group/finish",
        12447 => "/api/voicecall/group/notify",
        _ => return Err(format!("unsupported group call opcode: {op}")),
    };
    let wire_payload = normalize_group_http_payload(op, payload);
    let mut ctx = create_pc_context(None);
    ctx.uid = Some(snap.uid.clone());
    ctx.secret_key = Some(snap.secret_key.clone());
    ctx.imei = Some(snap.imei.clone());
    ctx.user_agent = Some(PC_USER_AGENT.into());
    ctx.api_type = PC_API_TYPE;
    ctx.api_version = PC_API_VERSION;
    let sig = Signalling::new(&snap.service_map).map_err(|e| e.to_string())?;
    zalo_protocol::http::pc_get_with_cookies(
        &ctx,
        &snap.secret_key,
        &sig.host,
        path,
        &wire_payload,
        Some(&snap.cookies),
    )
    .await
    .map_err(|e| e.to_string())
}

fn parse_relay(s: &str) -> Option<std::net::SocketAddr> {
    let t = s.trim().trim_start_matches("udp://");
    let addr: std::net::SocketAddr = t.parse().ok().or_else(|| {
        let (ip, port) = t.split_once('|')?;
        format!("{ip}:{port}").parse().ok()
    })?;
    crate::config::is_valid_relay_addr(&addr).then_some(addr)
}

pub(crate) fn media_config(
    ring: &GroupRing,
    host: &dyn RtcHost,
    video_effects: Arc<Mutex<VideoEffectsConfig>>,
) -> Option<GroupMediaConfig> {
    if !ring.media.has_viable_session() || ring.media.my_ssrc == 0 {
        return None;
    }
    let relays: Vec<std::net::SocketAddr> = ring
        .media
        .servers
        .iter()
        .filter_map(|s| parse_relay(s))
        .collect();
    if relays.is_empty() {
        return None;
    }
    Some(GroupMediaConfig {
        relays,
        rtcp_relays: ring
            .media
            .rtcp_servers
            .iter()
            .filter_map(|s| parse_relay(s))
            .collect(),
        session: ring.media.session.clone(),
        srtp_key: ring.media.srtp_key.clone(),
        call_id: ring.media.call_id_u32,
        own_short: ring.media.my_ssrc,
        host_short: ring.media.host_ssrc,
        video: ring.video,
        peers: ring
            .partners
            .iter()
            .filter_map(|m| m.id.parse::<u32>().ok())
            .collect(),
        data_dir: Some(host.data_dir().to_path_buf()),
        core_config: host.core_config(),
        noise_suppression: host.noise_suppression_enabled(),
        video_effects,
    })
}

pub(crate) fn apply_short_uids_to_ring(ring: &mut GroupRing, shorts: &[String]) {
    if shorts.is_empty() {
        return;
    }
    let long_by_short: HashMap<String, String> = ring
        .noise_map
        .iter()
        .map(|(l, s)| (s.clone(), l.clone()))
        .collect();
    let known: HashMap<String, GroupMember> = ring
        .partners
        .iter()
        .map(|m| (m.id.clone(), m.clone()))
        .collect();
    ring.partner_ids = shorts.iter().take(64).cloned().collect();
    let me = ring.receiver.clone();
    ring.partners
        .retain(|m| shorts.iter().any(|s| s == &m.id) || m.id == me);
    for s in shorts.iter().take(64) {
        if ring.partners.len() >= 64 {
            break;
        }
        if !ring.partners.iter().any(|m| &m.id == s) {
            let src = long_by_short.get(s).and_then(|l| known.get(l));
            ring.partners.push(GroupMember {
                id: s.clone(),
                name: src.map(|m| m.name.clone()).unwrap_or_default(),
                avatar: src.map(|m| m.avatar.clone()).unwrap_or_default(),
                call_state: Some(1),
                audio: Some(1),
                video: Some(1),
                join_time: None,
            });
        }
    }
}
