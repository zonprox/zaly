//! Group call media config (`GroupMediaInfo`), participant descriptor (`GroupMember`),
//! and `group/ping` parser.

use serde_json::Value;
use zalo_domain::model::call::GroupCallMember;

/// ZRTC media connection info for the group call room (`callSetting` in `group_request` / `12433` / `12043`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GroupMediaInfo {
    pub servers: Vec<String>,
    pub rtcp_servers: Vec<String>,
    pub session: String,
    pub srtp_key: String,
    pub rtp_addr_raw: String,
    pub rtcp_addr_raw: String,
    pub rtp_addr_v6: String,
    pub rtcp_addr_v6: String,
    pub call_id_u32: u32,
    pub my_ssrc: u32,
    pub host_ssrc: u32,
}

impl GroupMediaInfo {
    fn push_addr(out: &mut Vec<String>, s: &str) {
        let trimmed = s.trim();
        if !trimmed.is_empty() && !out.iter().any(|x| x == trimmed) {
            out.push(trimmed.to_string());
        }
    }

    pub fn absorb_from(&mut self, v: &Value) {
        self.absorb_depth(v, 0);
    }

    fn absorb_depth(&mut self, v: &Value, depth: u8) {
        if depth > 4 {
            return;
        }
        let obj = unwrap_json(v);
        if !obj.is_object() {
            return;
        }
        for sub_key in ["data", "params", "callSetting"] {
            if let Some(sub) = obj.get(sub_key) {
                self.absorb_depth(sub, depth + 1);
            }
        }
        self.absorb_flat(&obj);
    }

    fn absorb_flat(&mut self, obj: &Value) {
        if let Some(arr) = obj.get("servers").and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    Self::push_addr(&mut self.servers, s);
                } else if item.is_object() {
                    for k in ["rtpaddr", "rtpAddr", "rtpAddress", "addr"] {
                        let v = scalar(item.get(k));
                        if !v.is_empty() {
                            Self::push_addr(&mut self.servers, &v);
                            break;
                        }
                    }
                    for k in ["rtcpaddr", "rtcpAddr", "rtcpAddress"] {
                        let v = scalar(item.get(k));
                        if !v.is_empty() {
                            Self::push_addr(&mut self.rtcp_servers, &v);
                            break;
                        }
                    }
                    if self.rtp_addr_raw.is_empty() {
                        self.rtp_addr_raw = scalar(
                            item.get("rtpaddr")
                                .or_else(|| item.get("rtpAddr"))
                                .or_else(|| item.get("rtpAddress")),
                        );
                    }
                    if self.rtcp_addr_raw.is_empty() {
                        self.rtcp_addr_raw = scalar(
                            item.get("rtcpaddr")
                                .or_else(|| item.get("rtcpAddr"))
                                .or_else(|| item.get("rtcpAddress")),
                        );
                    }
                    if self.rtp_addr_v6.is_empty() {
                        self.rtp_addr_v6 = scalar(
                            item.get("rtpaddrIPv6")
                                .or_else(|| item.get("rtpAddrIPv6"))
                                .or_else(|| item.get("rtpIPv6")),
                        );
                    }
                    if self.rtcp_addr_v6.is_empty() {
                        self.rtcp_addr_v6 = scalar(
                            item.get("rtcpaddrIPv6")
                                .or_else(|| item.get("rtcpAddrIPv6"))
                                .or_else(|| item.get("rtcpIPv6")),
                        );
                    }
                }
            }
        }
        for k in ["rtpaddr", "rtpAddr", "rtpAddress"] {
            let v = scalar(obj.get(k));
            if !v.is_empty() {
                Self::push_addr(&mut self.servers, &v);
            }
        }
        let sess = scalar(obj.get("session").or_else(|| obj.get("sessId")));
        if sess.len() > self.session.len() {
            self.session = sess;
        }
        if let Some(zc) = obj.get("zrtcConfig") {
            let zc_obj = unwrap_json(zc);
            for k in ["srtpKey", "srtp_key", "key"] {
                let sk = scalar(zc_obj.get(k));
                if sk.len() >= 30 {
                    self.srtp_key = sk;
                    break;
                }
            }
        }
        let top_sk = scalar(obj.get("srtpKey").or_else(|| obj.get("srtp_key")));
        if top_sk.len() >= 30 {
            self.srtp_key = top_sk;
        }
    }

    pub fn has_viable_session(&self) -> bool {
        !self.servers.is_empty()
            && !self.session.trim().is_empty()
            && (self.session.len() >= 30 || self.srtp_key.len() >= 30)
    }
}

/// A participant in the group call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupMember {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub call_state: Option<u64>,
    pub audio: Option<u64>,
    pub video: Option<u64>,
    pub join_time: Option<u64>,
}

impl GroupMember {
    pub(crate) fn from_value(p: &Value) -> Option<Self> {
        let id = scalar(p.get("userId"));
        if id.is_empty() {
            return None;
        }
        Some(Self {
            id,
            name: scalar(p.get("name")),
            avatar: scalar(p.get("avatar")),
            call_state: num_of(p.get("callState")),
            audio: num_of(p.get("audioState").or_else(|| p.get("audiostate"))),
            video: num_of(p.get("videoState").or_else(|| p.get("videostate"))),
            join_time: num_of(p.get("timeJoinCall")),
        })
    }

    pub fn to_domain_member(&self, me: bool) -> GroupCallMember {
        GroupCallMember {
            id: self.id.clone(),
            name: self.name.clone(),
            avatar: self.avatar.clone(),
            muted: self.audio == Some(1),
            // Wire `videoState` is inverted relative to camera-on (0 = sending video).
            video: self.video == Some(0),
            call_state: self.call_state.map(|v| v as i64).unwrap_or(0),
            me,
            join_time: self.join_time,
        }
    }
}

pub(crate) fn unwrap_json(v: &Value) -> Value {
    match v {
        Value::String(s) => serde_json::from_str::<Value>(s.trim()).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

/// Parsed result of a `group/ping` (12097) response.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PingInfo {
    pub members: Vec<GroupMember>,
    pub has_roster: bool,
    pub num_members: Option<u64>,
    pub failed: bool,
}

pub fn parse_ping_response(data: &Value) -> PingInfo {
    if data.get("__error").is_some() {
        return PingInfo {
            members: Vec::new(),
            has_roster: false,
            num_members: None,
            failed: true,
        };
    }
    let mut objects: Vec<Value> = Vec::new();
    fn collect_ping_objs(v: &Value, depth: u8, out: &mut Vec<Value>) {
        if depth > 4 {
            return;
        }
        let obj = unwrap_json(v);
        if !obj.is_object() {
            return;
        }
        for k in ["params", "data"] {
            if let Some(sub) = obj.get(k) {
                collect_ping_objs(sub, depth + 1, out);
            }
        }
        out.push(obj);
    }
    collect_ping_objs(data, 0, &mut objects);
    let mut members: Vec<GroupMember> = Vec::new();
    let mut has_roster = false;
    let mut failed = false;
    let mut num_members = None;
    for obj in &objects {
        if !has_roster && let Some(arr) = obj.get("partnerInfo").and_then(Value::as_array) {
            members = arr.iter().filter_map(GroupMember::from_value).collect();
            has_roster = true;
        }
        if num_members.is_none() {
            num_members = num_of(obj.get("num_members").or_else(|| obj.get("numMembers")));
        }
        if let Some(e) = num_of(obj.get("error").or_else(|| obj.get("error_code")))
            && e != 0
        {
            failed = true;
        }
    }
    PingInfo {
        members,
        has_roster,
        num_members,
        failed,
    }
}

pub fn id_value(s: &str) -> Value {
    s.parse::<u64>()
        .map(Value::from)
        .unwrap_or_else(|_| Value::String(s.to_string()))
}

pub(crate) fn num_of(v: Option<&Value>) -> Option<u64> {
    v.and_then(|x| {
        x.as_u64()
            .or_else(|| x.as_str().and_then(|s| s.trim().parse().ok()))
    })
}

pub(crate) fn scalar(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn inner(ev: &Value) -> &Value {
    match ev.get("data") {
        Some(d) if d.is_object() => d,
        _ => ev,
    }
}
