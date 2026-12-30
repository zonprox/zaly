//! `CallManager` state, log redaction, and JSON signalling field extractors.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::mpsc;
use zalo_domain::events::DomainEvent;
use zalo_domain::model::call::{CallSnapshot, IncomingCallInfo, VideoEffectsConfig};
use zalo_media::screen::PortalCastSession;
use zalo_media::video::VideoCapture;

use crate::frame_hub::FrameHub;
use crate::host::RtcHost;

pub(crate) const CODEC_OPUS: &str =
    r#"[{"dynamicFptime":0,"frmPtime":20,"name":"opus/16000/1","payload":112}]"#;

pub(crate) enum Cmd {
    Hangup,
    Mute(bool),
    SpeakerOff(bool),
    Camera(bool),
    ScreenShareStart {
        capture: VideoCapture,
        portal: Option<PortalCastSession>,
    },
    ScreenShareStop,
    SetDevice {
        input: Option<String>,
        output: Option<String>,
    },
    SetNoiseSuppression(bool),
    SetVideoEffects(VideoEffectsConfig),
}

pub struct ActiveCall {
    pub call_id: u64,
    pub peer_uid: String,
    pub(crate) cmd: mpsc::UnboundedSender<Cmd>,
    pub(crate) muted: Arc<AtomicBool>,
    pub(crate) cam_on: Arc<AtomicBool>,
    pub(crate) cancel: Arc<AtomicBool>,
}

/// Currently ringing incoming call awaiting user accept or decline.
#[derive(Clone, Debug)]
pub struct IncomingCall {
    pub call_id: u64,
    pub peer_uid: String,
    pub peer_short: u32,
    pub our_short: u32,
    pub video: bool,
    pub servers: Vec<String>,
    pub p2p: Vec<std::net::SocketAddr>,
    pub session: String,
    pub srtp_key: String,
    pub peer_srtp_mode: i64,
}

pub struct CallManager {
    pub(crate) frames: Arc<FrameHub>,
    pub(crate) current: Mutex<Option<ActiveCall>>,
    pub(crate) incoming: Mutex<Option<IncomingCall>>,
    pub(crate) event_tx: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    /// Prevent opening two ScreenCast portal dialogs simultaneously in a 1:1 call.
    pub(crate) screen_share_pending: AtomicBool,
}

impl Default for CallManager {
    fn default() -> Self {
        Self::new(Arc::new(FrameHub::new()))
    }
}

impl CallManager {
    pub fn new(frames: Arc<FrameHub>) -> Self {
        Self {
            frames,
            current: Mutex::new(None),
            incoming: Mutex::new(None),
            event_tx: Mutex::new(None),
            screen_share_pending: AtomicBool::new(false),
        }
    }

    pub fn frames(&self) -> &Arc<FrameHub> {
        &self.frames
    }

    pub fn call_id(&self) -> Option<u64> {
        self.current
            .lock()
            .ok()
            .and_then(|c| c.as_ref().map(|c| c.call_id))
    }

    pub fn hangup(&self) -> bool {
        let Ok(cur) = self.current.lock() else {
            return false;
        };
        if let Some(call) = cur.as_ref() {
            call.cancel.store(true, Ordering::Release);
            let _ = call.cmd.send(Cmd::Hangup);
            true
        } else {
            false
        }
    }

    pub fn set_mute(&self, muted: bool) -> bool {
        let Ok(cur) = self.current.lock() else {
            return false;
        };
        if let Some(call) = cur.as_ref() {
            call.muted.store(muted, Ordering::Relaxed);
            let _ = call.cmd.send(Cmd::Mute(muted));
            true
        } else {
            false
        }
    }

    pub fn set_speaker_off(&self, off: bool) -> bool {
        let Ok(cur) = self.current.lock() else {
            return false;
        };
        if let Some(call) = cur.as_ref() {
            let _ = call.cmd.send(Cmd::SpeakerOff(off));
            true
        } else {
            false
        }
    }

    pub fn is_cam_on(&self) -> bool {
        self.current
            .lock()
            .ok()
            .and_then(|c| c.as_ref().map(|a| a.cam_on.load(Ordering::Acquire)))
            .unwrap_or(false)
    }

    pub fn set_camera(&self, on: bool) -> bool {
        let Ok(cur) = self.current.lock() else {
            return false;
        };
        if let Some(call) = cur.as_ref() {
            call.cam_on.store(on, Ordering::Release);
            let _ = call.cmd.send(Cmd::Camera(on));
            true
        } else {
            false
        }
    }

    pub fn stop_screen_share(&self) -> bool {
        let Ok(cur) = self.current.lock() else {
            return false;
        };
        if let Some(call) = cur.as_ref() {
            let _ = call.cmd.send(Cmd::ScreenShareStop);
            true
        } else {
            false
        }
    }

    pub(crate) fn start_screen_share_cmd(
        &self,
        expected_call_id: u64,
        capture: VideoCapture,
        portal: Option<PortalCastSession>,
    ) -> Result<(), (VideoCapture, Option<PortalCastSession>)> {
        let Ok(cur) = self.current.lock() else {
            return Err((capture, portal));
        };
        let Some(call) = cur.as_ref().filter(|c| c.call_id == expected_call_id) else {
            return Err((capture, portal));
        };
        if let Err(mpsc::error::SendError(Cmd::ScreenShareStart { capture, portal })) =
            call.cmd.send(Cmd::ScreenShareStart { capture, portal })
        {
            return Err((capture, portal));
        }
        Ok(())
    }

    pub fn set_audio_device(&self, input: Option<String>, output: Option<String>) -> bool {
        let Ok(cur) = self.current.lock() else {
            return false;
        };
        if let Some(call) = cur.as_ref() {
            let _ = call.cmd.send(Cmd::SetDevice { input, output });
            true
        } else {
            false
        }
    }

    pub fn set_noise_suppression(&self, enabled: bool) -> bool {
        let Ok(cur) = self.current.lock() else {
            return false;
        };
        if let Some(call) = cur.as_ref() {
            let _ = call.cmd.send(Cmd::SetNoiseSuppression(enabled));
            true
        } else {
            false
        }
    }

    pub fn set_video_effects(&self, effects: VideoEffectsConfig) -> bool {
        let Ok(cur) = self.current.lock() else {
            return false;
        };
        if let Some(call) = cur.as_ref() {
            let _ = call.cmd.send(Cmd::SetVideoEffects(effects));
            true
        } else {
            false
        }
    }

    pub fn incoming(&self) -> Option<IncomingCall> {
        self.incoming.lock().ok().and_then(|i| i.clone())
    }

    pub fn incoming_info(&self) -> Option<IncomingCallInfo> {
        self.incoming().map(|i| IncomingCallInfo {
            call_id: i.call_id,
            peer_uid: i.peer_uid,
            video: i.video,
        })
    }

    pub(crate) fn take_incoming(&self, call_id: u64) -> Option<IncomingCall> {
        let mut inc = self.incoming.lock().ok()?;
        if inc.as_ref().map(|i| i.call_id) == Some(call_id) {
            inc.take()
        } else {
            None
        }
    }

    pub(crate) fn clear_incoming(&self, call_id: u64) {
        if let Ok(mut inc) = self.incoming.lock()
            && inc.as_ref().map(|i| i.call_id) == Some(call_id)
        {
            *inc = None;
        }
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Summarize key/session presence and length for debugging without leaking secret prefixes or shapes.
pub(crate) fn short_key(s: &str) -> String {
    if s.is_empty() {
        "none".to_string()
    } else {
        format!("[REDACTED len={}]", s.len())
    }
}

fn is_secret_json_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "sessid"
            | "session"
            | "session_id"
            | "srtpkey"
            | "srtp_key"
            | "mediakey"
            | "token"
            | "key"
            | "secret"
            | "cookie"
            | "auth"
            | "password"
    )
}

/// Mask secret fields and long strings in debug JSON without leaking prefixes or shapes.
pub fn redact_long_strings(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, val) in m.iter_mut() {
                if is_secret_json_key(k) {
                    if val.is_string() {
                        *val = Value::String("[REDACTED]".to_string());
                    } else {
                        redact_long_strings(val);
                    }
                } else {
                    redact_long_strings(val);
                }
            }
        }
        Value::Array(a) => {
            for x in a.iter_mut() {
                redact_long_strings(x);
            }
        }
        Value::String(s) => {
            if (s.trim_start().starts_with('{') || s.trim_start().starts_with('['))
                && let Ok(mut p) = serde_json::from_str::<Value>(s)
            {
                redact_long_strings(&mut p);
                *s = p.to_string();
                return;
            }
            if s.len() > 28 {
                *s = "[REDACTED]".to_string();
            }
        }
        _ => {}
    }
}

/// Redact secret fields in answer JSON before writing debug logs.
pub fn call_engine_redact(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for (k, val) in m.iter_mut() {
                if is_secret_json_key(k) {
                    if val.is_string() {
                        *val = Value::String("[REDACTED]".to_string());
                    } else {
                        call_engine_redact(val);
                    }
                } else {
                    call_engine_redact(val);
                }
            }
        }
        Value::Array(a) => {
            for x in a.iter_mut() {
                call_engine_redact(x);
            }
        }
        Value::String(s) => {
            if (s.trim_start().starts_with('{') || s.trim_start().starts_with('['))
                && let Ok(mut p) = serde_json::from_str::<Value>(s)
            {
                call_engine_redact(&mut p);
                *s = p.to_string();
            }
        }
        _ => {}
    }
}

pub(crate) fn log(host: &dyn RtcHost, msg: impl AsRef<str>) {
    let safe = crate::config::sanitize_log_text(msg.as_ref());
    let line = format!("[{}] {safe}\n", now_ms() % 1_000_000);
    eprint!("{line}");
    crate::config::append_rotated_log(host.data_dir(), "call.log", &line);
}

pub(crate) fn emit(host: &dyn RtcHost, snap: CallSnapshot) {
    host.emit_event(DomainEvent::CallState(snap));
}

/// Find a 32-bit VoIP SSRC by priority key list across top-level fields and nested `params`.
pub(crate) fn extract_short_uid_recursive(v: &Value, keys: &[&str]) -> u32 {
    fn parse_u32_val(x: &Value) -> Option<u32> {
        let n = x
            .as_u64()
            .or_else(|| x.as_str().and_then(|s| s.trim().parse::<u64>().ok()))?;
        if n > 0 && n <= u32::MAX as u64 {
            Some(n as u32)
        } else {
            None
        }
    }
    for k in keys {
        if let Some(id) = v.get(*k).and_then(parse_u32_val) {
            return id;
        }
    }
    if let Some(p) = v.get("params") {
        if p.is_object() {
            let id = extract_short_uid_recursive(p, keys);
            if id != 0 {
                return id;
            }
        } else if let Some(s) = p.as_str()
            && let Ok(parsed) = serde_json::from_str::<Value>(s)
        {
            let id = extract_short_uid_recursive(&parsed, keys);
            if id != 0 {
                return id;
            }
        }
    }
    0
}

pub(crate) fn extract_str_field(v: &Value, keys: &[&str]) -> String {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                return t.to_string();
            }
        }
    }
    if let Some(p) = v.get("params") {
        if p.is_object() {
            return extract_str_field(p, keys);
        } else if let Some(s) = p.as_str()
            && let Ok(parsed) = serde_json::from_str::<Value>(s)
        {
            return extract_str_field(&parsed, keys);
        }
    }
    String::new()
}

pub(crate) fn answer_response_error_code(resp: &Value) -> i64 {
    resp.get("error_code").and_then(|v| v.as_i64()).unwrap_or(0)
}

pub(crate) fn embedded_json(s: &str) -> Option<Value> {
    let t = s.trim();
    if t.starts_with('{') || t.starts_with('[') {
        serde_json::from_str(t).ok()
    } else {
        None
    }
}

pub(crate) fn find_u64_rec(v: &Value, keys: &[&str]) -> Option<u64> {
    match v {
        Value::Object(map) => {
            for key in keys {
                if let Some(x) = map.get(*key) {
                    if let Some(n) = x.as_u64() {
                        return Some(n);
                    }
                    if let Some(n) = x.as_str().and_then(|s| s.trim().parse::<u64>().ok()) {
                        return Some(n);
                    }
                }
            }
            map.values().find_map(|x| find_u64_rec(x, keys))
        }
        Value::Array(arr) => arr.iter().find_map(|x| find_u64_rec(x, keys)),
        Value::String(s) => embedded_json(s).and_then(|v| find_u64_rec(&v, keys)),
        _ => None,
    }
}

pub(crate) fn find_bool_rec(v: &Value, keys: &[&str]) -> Option<bool> {
    match v {
        Value::Object(map) => {
            for key in keys {
                if let Some(b) = map.get(*key).and_then(Value::as_bool) {
                    return Some(b);
                }
            }
            map.values().find_map(|x| find_bool_rec(x, keys))
        }
        Value::Array(arr) => arr.iter().find_map(|x| find_bool_rec(x, keys)),
        Value::String(s) => embedded_json(s).and_then(|v| find_bool_rec(&v, keys)),
        _ => None,
    }
}

pub(crate) fn parse_relay_str(s: &str) -> Option<std::net::SocketAddr> {
    let s = s.trim();
    let addr: std::net::SocketAddr = if let Ok(addr) = s.parse::<std::net::SocketAddr>() {
        addr
    } else if let Some((ip, port)) = s.split_once('|') {
        format!("{}:{}", ip.trim(), port.trim()).parse().ok()?
    } else {
        return None;
    };
    crate::config::is_valid_relay_addr(&addr).then_some(addr)
}

/// Collect relay server addresses in priority order, unwrapping nested JSON strings.
pub(crate) fn collect_relays(v: &Value) -> Vec<std::net::SocketAddr> {
    const MAX_RELAY_CANDIDATES: usize = 16;
    const PRIORITY: [&str; 10] = [
        "serverAddr",
        "serverResult",
        "rtpaddr",
        "rtpSerIp",
        "rtpSerIP",
        "rtpIP",
        "rtpAddress",
        "rtcpAddress",
        "rtp",
        "rtcp",
    ];
    fn push(out: &mut Vec<std::net::SocketAddr>, s: &str) {
        if out.len() >= MAX_RELAY_CANDIDATES {
            return;
        }
        if let Some(addr) = parse_relay_str(s)
            && !out.contains(&addr)
        {
            out.push(addr);
        }
    }
    fn walk(v: &Value, out: &mut Vec<std::net::SocketAddr>) {
        if out.len() >= MAX_RELAY_CANDIDATES {
            return;
        }
        match v {
            Value::String(s) => {
                push(out, s);
                if let Some(parsed) = embedded_json(s) {
                    walk(&parsed, out);
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    if out.len() >= MAX_RELAY_CANDIDATES {
                        break;
                    }
                    walk(item, out);
                }
            }
            Value::Object(map) => {
                for key in PRIORITY {
                    if let Some(found) = map.get(key) {
                        walk(found, out);
                    }
                }
                for (key, value) in map {
                    if !PRIORITY.contains(&key.as_str()) {
                        walk(value, out);
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, &mut out);
    out
}

pub(crate) fn collect_p2p_candidates(v: &Value) -> Vec<std::net::SocketAddr> {
    const MAX_P2P_CANDIDATES: usize = 16;
    fn walk(v: &Value, out: &mut Vec<std::net::SocketAddr>) {
        if out.len() >= MAX_P2P_CANDIDATES {
            return;
        }
        match v {
            Value::Object(map) => {
                if let Some(Value::Array(arr)) = map.get("p2p") {
                    for item in arr {
                        if out.len() >= MAX_P2P_CANDIDATES {
                            break;
                        }
                        let ip = item.get("ip").and_then(Value::as_str).unwrap_or("");
                        let port = item
                            .get("port")
                            .and_then(|x| x.as_u64().or_else(|| x.as_str()?.trim().parse().ok()))
                            .unwrap_or(0) as u16;
                        if port != 0
                            && let Ok(addr) = format!("{ip}:{port}").parse::<std::net::SocketAddr>()
                            && crate::config::is_valid_p2p_addr(&addr)
                            && !out.contains(&addr)
                        {
                            out.push(addr);
                        }
                    }
                }
                for child in map.values() {
                    if out.len() >= MAX_P2P_CANDIDATES {
                        break;
                    }
                    walk(child, out);
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    if out.len() >= MAX_P2P_CANDIDATES {
                        break;
                    }
                    walk(item, out);
                }
            }
            Value::String(s) => {
                if let Some(parsed) = embedded_json(s) {
                    walk(&parsed, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, &mut out);
    out
}

pub(crate) fn event_is_video(d: &Value) -> bool {
    if let Some(n) = find_u64_rec(d, &["callType", "videoCallType"]) {
        return n != 0;
    }
    find_bool_rec(d, &["video", "videoCall"]).unwrap_or(false)
}

pub(crate) fn find_str_rec(root: &Value, keys: &[&str]) -> String {
    fn walk(v: &Value, keys: &[&str]) -> Option<String> {
        match v {
            Value::Object(m) => {
                for k in keys {
                    if let Some(s) = m
                        .get(*k)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        return Some(s.to_string());
                    }
                }
                m.values().find_map(|c| walk(c, keys))
            }
            Value::Array(arr) => arr.iter().find_map(|c| walk(c, keys)),
            Value::String(s) => embedded_json(s).and_then(|p| walk(&p, keys)),
            _ => None,
        }
    }
    walk(root, keys).unwrap_or_default()
}

pub(crate) fn find_str_deep_val(root: &Value, keys: &[&str]) -> String {
    fn walk(v: &Value, keys: &[&str]) -> Option<String> {
        match v {
            Value::Object(m) => {
                for k in keys {
                    if let Some(Value::String(s)) = m.get(*k)
                        && !s.is_empty()
                    {
                        return Some(s.clone());
                    }
                }
                m.values().find_map(|c| walk(c, keys))
            }
            Value::Array(a) => a.iter().find_map(|c| walk(c, keys)),
            Value::String(s) => embedded_json(s).and_then(|p| walk(&p, keys)),
            _ => None,
        }
    }
    walk(root, keys).unwrap_or_default()
}

/// Verify that a VoIP WebSocket event originates from the authenticated call peer
/// (or optionally from our own UID/short-UID for multi-device `cancel`/`end_call` sync).
pub(crate) fn voip_event_sender_allowed(
    ev: &zalo_protocol::voip::events::VoipEvent,
    peer: &str,
    short_peer: &str,
    peer_short: u32,
    own_uid: &str,
    own_short: u32,
    allow_own_sync: bool,
) -> bool {
    let peer_short_str = (peer_short != 0).then(|| peer_short.to_string());
    let own_short_str = (own_short != 0).then(|| own_short.to_string());
    let matches_id = |id: &str| -> bool {
        if id.is_empty() {
            return false;
        }
        (!peer.is_empty() && id == peer)
            || (!short_peer.is_empty() && id == short_peer)
            || peer_short_str.as_deref() == Some(id)
            || (allow_own_sync
                && ((!own_uid.is_empty() && id == own_uid) || own_short_str.as_deref() == Some(id)))
    };
    matches_id(ev.uid_from.trim()) || matches_id(ev.uid_n.trim())
}

pub(crate) struct SetupTermCheck<'a> {
    pub cancel: &'a AtomicBool,
    pub cid: &'a str,
    pub peer: &'a str,
    pub short_peer: &'a str,
    pub peer_short: u32,
    pub own_uid: &'a str,
    pub own_short: u32,
    pub acts: &'a [&'a str],
}

pub(crate) fn ws_event_terminates(v: &Value, term: &SetupTermCheck<'_>) -> bool {
    zalo_protocol::voip::events::parse_voip_events(v)
        .iter()
        .any(|ev| {
            let allow_own_sync = matches!(ev.act.as_str(), "cancel" | "end_call");
            ev.call_id.as_deref() == Some(term.cid)
                && term.acts.contains(&ev.act.as_str())
                && voip_event_sender_allowed(
                    ev,
                    term.peer,
                    term.short_peer,
                    term.peer_short,
                    term.own_uid,
                    term.own_short,
                    allow_own_sync,
                )
        })
}

pub(crate) fn drain_setup_termination(
    term: &SetupTermCheck<'_>,
    rx: &mut mpsc::UnboundedReceiver<Cmd>,
    ws_rx: &mut mpsc::UnboundedReceiver<Value>,
) -> bool {
    if term.cancel.load(Ordering::Acquire) {
        return true;
    }
    loop {
        match rx.try_recv() {
            Ok(Cmd::Hangup) | Err(mpsc::error::TryRecvError::Disconnected) => return true,
            Ok(_) => continue,
            Err(mpsc::error::TryRecvError::Empty) => break,
        }
    }
    loop {
        match ws_rx.try_recv() {
            Ok(v) => {
                if ws_event_terminates(&v, term) {
                    return true;
                }
            }
            Err(mpsc::error::TryRecvError::Disconnected) => return true,
            Err(mpsc::error::TryRecvError::Empty) => break,
        }
    }
    false
}
