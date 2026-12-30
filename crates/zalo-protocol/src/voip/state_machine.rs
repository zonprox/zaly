//! 1-to-1 call state machine (pure logic, no I/O).
//!
//! Caller: Idle -> Dialing -> Ringing (ring_ring) -> Connecting (answer) -> Connected
//! Callee: Idle -> Ringing (request) -> Connecting (answer) -> Connected
//! Any: end_call -> Ended.

use serde_json::Value;

use super::events::VoipEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallRole {
    Caller,
    Callee,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    Idle,
    Dialing,
    Ringing,
    Connecting,
    Connected,
    Ended,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CallAction {
    None,
    /// Callee needs to send `ring_ring` to caller.
    SendRingRing,
    /// Caller needs to send `answerack`.
    SendAnswerAck,
    /// Start media: relay + peer's key.
    StartMedia {
        relay: String,
        remote_session: String,
    },
    /// Ended; call `endcall`/`logendcall`.
    Ended,
}

#[derive(Debug, Clone)]
pub struct CallSession {
    pub call_id: String,
    pub peer_uid: String,
    pub role: CallRole,
    pub state: CallState,
    /// Own session/key (first 30 chars used as SRTP key).
    pub local_session: Option<String>,
    /// Peer session/key (from `answer.sessId` or `request`).
    pub remote_session: Option<String>,
    pub relay: Option<String>,
    pub stream_id: Option<[u8; 4]>,
}

impl CallSession {
    pub fn caller(call_id: impl Into<String>, peer_uid: impl Into<String>) -> Self {
        Self {
            call_id: call_id.into(),
            peer_uid: peer_uid.into(),
            role: CallRole::Caller,
            state: CallState::Dialing,
            local_session: None,
            remote_session: None,
            relay: None,
            stream_id: None,
        }
    }

    pub fn callee(call_id: impl Into<String>, peer_uid: impl Into<String>) -> Self {
        Self {
            call_id: call_id.into(),
            peer_uid: peer_uid.into(),
            role: CallRole::Callee,
            state: CallState::Ringing,
            local_session: None,
            remote_session: None,
            relay: None,
            stream_id: None,
        }
    }

    pub fn set_local_session(&mut self, session: String, relay: Option<String>) {
        self.local_session = Some(session);
        if relay.is_some() {
            self.relay = relay;
        }
    }

    /// Handle 1 VoIP event; return the action to take.
    pub fn on_event(&mut self, ev: &VoipEvent) -> CallAction {
        if let Some(cid) = &ev.call_id
            && !self.call_id.is_empty()
            && *cid != self.call_id
        {
            return CallAction::None;
        }
        match ev.act.as_str() {
            "ring_ring" => {
                if self.role == CallRole::Caller {
                    self.state = CallState::Ringing;
                }
                CallAction::None
            }
            "request" => {
                if self.role == CallRole::Callee {
                    self.state = CallState::Ringing;
                    return CallAction::SendRingRing;
                }
                CallAction::None
            }
            "answer" => {
                if self.role != CallRole::Caller {
                    return CallAction::None;
                }
                let remote = ev
                    .str_param("sessId")
                    .or_else(|| ev.str_param("session"))
                    .unwrap_or_default()
                    .to_string();
                let relay = ev
                    .str_param("rtpSerIp")
                    .or_else(|| ev.str_param("rtpIP"))
                    .or_else(|| ev.str_param("rtpAddress"))
                    .unwrap_or_default()
                    .to_string();
                if !remote.is_empty() {
                    self.remote_session = Some(remote.clone());
                }
                if !relay.is_empty() {
                    self.relay = Some(relay.clone());
                }
                self.state = CallState::Connecting;
                if remote.is_empty() || relay.is_empty() {
                    return CallAction::SendAnswerAck;
                }
                CallAction::StartMedia {
                    relay,
                    remote_session: remote,
                }
            }
            "end_call" | "cancel" | "logendcall" => {
                self.state = CallState::Ended;
                CallAction::Ended
            }
            _ => CallAction::None,
        }
    }

    pub fn mark_connected(&mut self) {
        self.state = CallState::Connected;
    }
}

/// Data extracted from HTTP `requestcall` response.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RequestCallData {
    pub session: Option<String>,
    pub rtp: Option<String>,
    pub extend_data: Option<String>,
    /// Relay servers (`data.servers[].rtpaddr`) for echo probing.
    pub servers: Vec<String>,
    /// Short uid of caller/callee (voicecall API uses these IDs).
    pub from_id: Option<String>,
    pub to_id: Option<String>,
    /// `zrtc_config.srtpKey` — server generates the media key and returns it to the caller in the
    /// response (callee receives the same key via the `request` event).
    pub srtp_key: Option<String>,
}

fn find_str(v: &Value, keys: &[&str]) -> Option<String> {
    match v {
        Value::Object(m) => {
            for k in keys {
                if let Some(s) = m.get(*k).and_then(|x| x.as_str())
                    && !s.is_empty()
                {
                    return Some(s.to_string());
                }
            }
            for x in m.values() {
                if let Some(s) = find_str(x, keys) {
                    return Some(s);
                }
            }
            None
        }
        Value::Array(a) => a.iter().find_map(|x| find_str(x, keys)),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                serde_json::from_str::<Value>(trimmed)
                    .ok()
                    .and_then(|parsed| find_str(&parsed, keys))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Find session/relay in response (supports both `/data/...` envelope on direct HTTP
/// calls and flat `/...` object after unwrapping `data`).
pub fn parse_request_call_response(v: &Value) -> RequestCallData {
    let parsed_str;
    let root = match v {
        Value::String(s) => {
            parsed_str = serde_json::from_str::<Value>(s.trim()).unwrap_or(Value::Null);
            &parsed_str
        }
        other => other,
    };

    let mut servers = Vec::new();
    let srv_arr = root
        .pointer("/data/servers")
        .or_else(|| root.pointer("/servers"))
        .and_then(|x| x.as_array());
    if let Some(arr) = srv_arr {
        for s in arr {
            let addr = s
                .get("rtpaddr")
                .or_else(|| s.get("rtp"))
                .and_then(|x| x.as_str());
            if let Some(addr) = addr
                && !addr.is_empty()
                && !servers.iter().any(|x| x == addr)
            {
                servers.push(addr.to_string());
            }
        }
    }
    fn id_field(v: &Value, key: &str) -> Option<String> {
        v.pointer(&format!("/data/{key}"))
            .or_else(|| v.pointer(&format!("/{key}")))
            .and_then(|x| {
                x.as_str()
                    .map(str::to_string)
                    .or_else(|| x.as_u64().map(|n| n.to_string()))
                    .or_else(|| x.as_i64().map(|n| n.to_string()))
            })
    }
    RequestCallData {
        session: find_str(root, &["session", "session_id", "sessId"]),
        rtp: find_str(root, &["rtpSerIp", "rtpAddress", "rtpIP", "rtpaddr", "rtp"]),
        extend_data: find_str(root, &["extendData", "extraData"]),
        servers,
        from_id: id_field(root, "fromId"),
        to_id: id_field(root, "toId"),
        // Media key lives inside `zrtc_config` (nested object) — use an explicit pointer,
        // not `find_str`, to avoid matching unrelated fields with the same name.
        srtp_key: root
            .pointer("/data/zrtc_config/srtpKey")
            .or_else(|| root.pointer("/zrtc_config/srtpKey"))
            .and_then(|x| x.as_str())
            .filter(|s| s.len() >= 30)
            .map(str::to_string),
    }
}

/// Generate **callee** session — first 30 chars are the SRTP key.
///
/// Caller gets the session from `requestcall`; callee has no equivalent API, so it
/// generates one locally (same charset, same length 152) and sends it in `answer`.
pub fn random_session(len: usize) -> String {
    use rand::RngExt as _;
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_-";
    let mut rng = rand::rng();
    let bytes: Vec<u8> = (0..len)
        .map(|_| CHARS[rng.random_range(0..CHARS.len())])
        .collect();
    String::from_utf8(bytes).expect("ascii")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(act: &str, params: Value) -> VoipEvent {
        VoipEvent {
            act: act.into(),
            call_id: Some("123".into()),
            uid_from: "999".into(),
            uid_n: "888".into(),
            data: json!({}),
            params,
        }
    }

    #[test]
    fn caller_flow() {
        let mut c = CallSession::caller("123", "999");
        assert_eq!(c.on_event(&ev("ring_ring", json!({}))), CallAction::None);
        assert_eq!(c.state, CallState::Ringing);
        let a = c.on_event(&ev(
            "answer",
            json!({"sessId": "abc", "rtpSerIp": "203.0.113.7:4200"}),
        ));
        assert_eq!(
            a,
            CallAction::StartMedia {
                relay: "203.0.113.7:4200".into(),
                remote_session: "abc".into()
            }
        );
        assert_eq!(c.state, CallState::Connecting);
        c.mark_connected();
        assert_eq!(c.state, CallState::Connected);
        assert_eq!(c.on_event(&ev("end_call", json!({}))), CallAction::Ended);
        assert_eq!(c.state, CallState::Ended);
    }

    #[test]
    fn callee_flow() {
        let mut c = CallSession::callee("123", "999");
        assert_eq!(
            c.on_event(&ev("request", json!({}))),
            CallAction::SendRingRing
        );
        assert_eq!(c.state, CallState::Ringing);
        c.set_local_session("localkey".into(), Some("198.51.100.1:4200".into()));
        assert_eq!(c.local_session.as_deref(), Some("localkey"));
        assert_eq!(c.relay.as_deref(), Some("198.51.100.1:4200"));
    }

    #[test]
    fn ignore_other_call() {
        let mut c = CallSession::caller("123", "999");
        let mut e = ev("answer", json!({"sessId": "x", "rtpSerIp": "y"}));
        e.call_id = Some("999".into());
        assert_eq!(c.on_event(&e), CallAction::None);
        assert_eq!(c.state, CallState::Dialing);
    }

    #[test]
    fn parse_response() {
        let v = json!({"data":{"session":"abc","rtpSerIp":"203.0.113.7:4200","extendData":"{}"}});
        let d = parse_request_call_response(&v);
        assert_eq!(d.session.as_deref(), Some("abc"));
        assert_eq!(d.rtp.as_deref(), Some("203.0.113.7:4200"));
        assert_eq!(d.extend_data.as_deref(), Some("{}"));
    }

    #[test]
    fn parse_unwrapped_ipc_response() {
        let v = json!({
            "sessId": "sess-152",
            "rtpIP": "203.0.113.7:4200",
            "servers": [{"rtpaddr": "203.0.113.8:4200", "rtcpaddr": "203.0.113.8:4200"}],
            "fromId": 100589984,
            "toId": 200689985
        });
        let d = parse_request_call_response(&v);
        assert_eq!(d.session.as_deref(), Some("sess-152"));
        assert_eq!(d.rtp.as_deref(), Some("203.0.113.7:4200"));
        assert_eq!(d.servers, vec!["203.0.113.8:4200"]);
        assert_eq!(d.from_id.as_deref(), Some("100589984"));
        assert_eq!(d.to_id.as_deref(), Some("200689985"));
    }

    #[test]
    fn random_session_shape() {
        let s = random_session(152);
        assert_eq!(s.len(), 152);
        assert!(
            s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        );
        assert_ne!(random_session(152), s);
        assert!(crate::voip::srtp::SrtpKey::from_session_blob(&s).is_ok());
    }
}
