//! Group call ringing and setup state (`GroupRing`) and Zalo signal payload builders.

use serde_json::{Value, json};
use zalo_domain::i18n::{Lang, t};

use crate::group::media_info::{
    GroupMediaInfo, GroupMember, id_value, inner, num_of, parse_ping_response, scalar, unwrap_json,
};
use crate::group::roster::IN_ROOM_CALL_STATE;

/// Parameters for constructing an outgoing [`GroupRing`].
#[derive(Debug, Clone)]
pub struct OutgoingGroupRingParams {
    pub call_id: u64,
    pub group_id: String,
    pub name: String,
    pub avatar: String,
    pub own_uid: u32,
    pub video: bool,
    pub invited: Vec<GroupMember>,
}

/// Group call ringing or setup state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupRing {
    pub call_id: String,
    pub group_id: String,
    /// 18-digit group ID matching the conversation ID.
    pub group_noise_id: String,
    pub host: String,
    pub receiver: String,
    pub name: String,
    pub avatar: String,
    pub video: bool,
    pub members: usize,
    pub host_name: String,
    pub host_uid64: String,
    pub noise_map: Vec<(String, String)>,
    pub call_type: u64,
    pub long_partners: Vec<String>,
    pub max_users: u64,
    pub partner_ids: Vec<String>,
    pub my_call_state: Option<u64>,
    pub my_audio_state: Option<u64>,
    pub my_video_state: Option<u64>,
    pub partners: Vec<GroupMember>,
    pub ping_interval_secs: u64,
    pub media: GroupMediaInfo,
}

impl GroupRing {
    /// Construct from a `group_request` event using the default (`Lang::Vi`) locale.
    pub fn from_event(ev: &Value) -> Option<Self> {
        Self::from_event_with_lang(ev, Lang::Vi)
    }

    /// Construct from a `group_request` event. Returns `None` if `id` is missing.
    pub fn from_event_with_lang(ev: &Value, lang: Lang) -> Option<Self> {
        let d = inner(ev);
        let call_id = scalar(d.get("id"));
        if call_id.is_empty() {
            return None;
        }
        let host = scalar(d.get("hostCall"));
        let partners = d.get("partnerInfo").and_then(Value::as_array);
        let host_name = partners
            .and_then(|a| {
                a.iter()
                    .find(|p| !host.is_empty() && scalar(p.get("userId")) == host)
                    .map(|p| scalar(p.get("name")))
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| scalar(d.get("Dname")));
        let host_uid64 = d
            .get("mapNoiseId")
            .and_then(Value::as_object)
            .and_then(|m| {
                m.iter()
                    .find(|(_, v)| !host.is_empty() && scalar(Some(*v)) == host)
                    .map(|(k, _)| k.trim().to_string())
            })
            .unwrap_or_default();
        let noise_map: Vec<(String, String)> = d
            .get("mapNoiseId")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.trim().to_string(), scalar(Some(v))))
                    .filter(|(k, v)| !k.is_empty() && !v.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let name = {
            let n = scalar(d.get("groupName"));
            if n.is_empty() {
                let dn = scalar(d.get("Dname"));
                if dn.is_empty() {
                    t(lang, "Cuộc gọi nhóm", "Group call").to_string()
                } else {
                    dn
                }
            } else {
                n
            }
        };
        let avatar = {
            let a = scalar(d.get("groupAvatar"));
            if a.is_empty() {
                scalar(d.get("avatar"))
            } else {
                a
            }
        };
        let call_type = num_of(d.get("callType")).unwrap_or(1);
        let video = matches!(call_type, 1 | 3 | 6);
        let receiver = scalar(d.get("receiverId"));
        let me = partners.and_then(|a| {
            a.iter()
                .find(|p| !receiver.is_empty() && scalar(p.get("userId")) == receiver)
        });
        let partner_list: Vec<GroupMember> = partners
            .map(|a| a.iter().filter_map(GroupMember::from_value).collect())
            .unwrap_or_default();
        let ping_interval_secs = match num_of(d.get("interval")) {
            Some(v) if v >= 1000 => (v / 1000).clamp(3, 30),
            Some(v) if v > 0 => v.clamp(3, 30),
            _ => 10,
        };
        let partner_ids: Vec<String> = partners
            .map(|a| {
                a.iter()
                    .map(|p| scalar(p.get("userId")))
                    .filter(|x| !x.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let mut media = GroupMediaInfo {
            call_id_u32: call_id.parse::<u64>().unwrap_or(0) as u32,
            my_ssrc: receiver.parse::<u64>().unwrap_or(0) as u32,
            host_ssrc: host.parse::<u64>().unwrap_or(0) as u32,
            ..Default::default()
        };
        media.absorb_from(d);
        Some(Self {
            call_id,
            group_id: scalar(d.get("groupId")),
            group_noise_id: scalar(d.get("groupNoiseId")),
            host,
            receiver,
            name,
            avatar,
            video,
            members: partners.map(Vec::len).unwrap_or(0),
            host_name,
            host_uid64,
            long_partners: noise_map.iter().map(|(l, _)| l.clone()).collect(),
            max_users: num_of(d.get("maxUsers")).unwrap_or(10),
            noise_map,
            call_type,
            partner_ids,
            my_call_state: me.and_then(|p| num_of(p.get("callState"))),
            my_audio_state: me.and_then(|p| num_of(p.get("audioState"))),
            my_video_state: me.and_then(|p| num_of(p.get("videoState"))),
            partners: partner_list,
            ping_interval_secs,
            media,
        })
    }

    pub fn new_outgoing(
        call_id: u64,
        group_id: String,
        name: String,
        avatar: String,
        own_uid: u32,
        video: bool,
        invited: Vec<GroupMember>,
    ) -> Self {
        Self::new_outgoing_with_lang(
            OutgoingGroupRingParams {
                call_id,
                group_id,
                name,
                avatar,
                own_uid,
                video,
                invited,
            },
            Lang::Vi,
        )
    }

    pub fn new_outgoing_with_lang(params: OutgoingGroupRingParams, lang: Lang) -> Self {
        let OutgoingGroupRingParams {
            call_id,
            group_id,
            name,
            avatar,
            own_uid,
            video,
            invited,
        } = params;
        let me = if own_uid != 0 {
            own_uid.to_string()
        } else {
            String::new()
        };
        let mut partner_ids: Vec<String> = invited
            .iter()
            .map(|m| m.id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        if !me.is_empty() && !partner_ids.iter().any(|x| x == &me) {
            partner_ids.push(me.clone());
        }
        let mut partners = invited;
        if !me.is_empty() && !partners.iter().any(|m| m.id == me) {
            partners.push(GroupMember {
                id: me.clone(),
                name: t(lang, "Tôi", "Me").to_string(),
                avatar: String::new(),
                call_state: Some(IN_ROOM_CALL_STATE),
                audio: Some(0),
                video: Some(if video { 0 } else { 1 }),
                join_time: None,
            });
        }
        let members = partners.len();
        Self {
            call_id: call_id.to_string(),
            group_id: group_id.clone(),
            group_noise_id: group_id,
            host: me.clone(),
            receiver: me,
            name: if name.trim().is_empty() {
                t(lang, "Cuộc gọi nhóm", "Group call").to_string()
            } else {
                name
            },
            avatar,
            video,
            members,
            host_name: String::new(),
            host_uid64: String::new(),
            long_partners: Vec::new(),
            max_users: 10,
            noise_map: Vec::new(),
            call_type: if video { 1 } else { 0 },
            partner_ids,
            my_call_state: Some(IN_ROOM_CALL_STATE),
            my_audio_state: Some(0),
            my_video_state: Some(if video { 0 } else { 1 }),
            partners,
            ping_interval_secs: 10,
            media: GroupMediaInfo {
                call_id_u32: call_id as u32,
                my_ssrc: own_uid,
                host_ssrc: own_uid,
                ..Default::default()
            },
        }
    }

    pub fn absorb_signal_response(&mut self, data: &Value) {
        self.media.absorb_from(data);
        let mut objects: Vec<Value> = Vec::new();
        fn collect_objs(v: &Value, depth: u8, out: &mut Vec<Value>) {
            if depth > 4 {
                return;
            }
            let obj = unwrap_json(v);
            if !obj.is_object() {
                return;
            }
            for k in ["data", "params"] {
                if let Some(sub) = obj.get(k) {
                    collect_objs(sub, depth + 1, out);
                }
            }
            out.push(obj);
        }
        collect_objs(data, 0, &mut objects);
        for obj in &objects {
            if let Some(cid) = num_of(obj.get("callId").or_else(|| obj.get("id")))
                && cid > 0
            {
                self.call_id = cid.to_string();
                self.media.call_id_u32 = cid as u32;
            }
            if let Some(iv) = num_of(obj.get("interval"))
                && iv > 0
            {
                self.ping_interval_secs = if iv >= 1000 {
                    (iv / 1000).clamp(3, 30)
                } else {
                    iv.clamp(3, 30)
                };
            }
            if let Some(m) = num_of(obj.get("maxUsers"))
                && m > 0
            {
                self.max_users = m;
            }
            if let Some(gid) = num_of(obj.get("groupId")) {
                let s = gid.to_string();
                if !s.is_empty() && s.len() <= 10 {
                    self.group_id = s;
                }
            }
            if let Some(map) = obj.get("noise").and_then(Value::as_object) {
                for (long, short) in map {
                    let long = long.trim();
                    let short = scalar(Some(short));
                    if long.is_empty() || short.is_empty() || short == "-1" {
                        continue;
                    }
                    if !self.noise_map.iter().any(|(l, _)| l == long) {
                        self.noise_map.push((long.to_string(), short));
                    }
                }
                let longs: Vec<String> = self.noise_map.iter().map(|(l, _)| l.clone()).collect();
                if !longs.is_empty() {
                    self.long_partners = longs;
                }
            } else if let Some(arr) = obj.get("noise").and_then(Value::as_array) {
                let to_ids: Vec<String> = obj
                    .get("toId")
                    .and_then(|v| {
                        if let Some(a) = v.as_array() {
                            Some(a.clone())
                        } else {
                            unwrap_json(v).as_array().cloned()
                        }
                    })
                    .unwrap_or_default()
                    .iter()
                    .map(|x| scalar(Some(x)))
                    .collect();
                if to_ids.len() == arr.len() {
                    for (long_v, short) in arr.iter().zip(to_ids.iter()) {
                        let long = scalar(Some(long_v));
                        if !long.is_empty()
                            && !short.is_empty()
                            && short != "-1"
                            && !self.noise_map.iter().any(|(l, _)| l == &long)
                        {
                            self.noise_map.push((long, short.clone()));
                        }
                    }
                }
            }
        }
        let info = parse_ping_response(data);
        for m in info.members {
            if !self.partner_ids.iter().any(|x| x == &m.id) {
                self.partner_ids.push(m.id.clone());
            }
            if let Some(cur) = self.partners.iter_mut().find(|x| x.id == m.id) {
                if cur.name.is_empty() && !m.name.is_empty() {
                    cur.name = m.name.clone();
                }
                if cur.avatar.is_empty() && !m.avatar.is_empty() {
                    cur.avatar = m.avatar.clone();
                }
                if m.call_state.is_some() {
                    cur.call_state = m.call_state;
                }
                if m.audio.is_some() {
                    cur.audio = m.audio;
                }
                if m.video.is_some() {
                    cur.video = m.video;
                }
                if m.join_time.is_some() {
                    cur.join_time = m.join_time;
                }
            } else {
                self.partners.push(m);
            }
        }
        self.members = self.partners.len().max(self.members);
    }

    fn partners_json(&self) -> Value {
        Value::Array(self.partner_ids.iter().map(|p| id_value(p)).collect())
    }

    pub fn requestcall_payload(&self, type_request: u64) -> Value {
        let invited: Vec<Value> = self
            .partner_ids
            .iter()
            .filter(|p| p.as_str() != self.receiver.as_str())
            .map(|p| id_value(p))
            .collect();
        json!({
            "groupId": id_value(&self.group_id),
            "callId": id_value(&self.call_id),
            "typeRequest": type_request,
            "data": "",
            "partners": Value::Array(invited),
        })
    }

    pub fn add_user_payload(
        &self,
        callee_long: &str,
        partners_long: &[String],
        session: &str,
    ) -> Value {
        json!({
            "calleeId": callee_long,
            "callId": id_value(&self.call_id),
            "callType": self.call_type,
            "hostCall": id_value(&self.host),
            "data": "",
            "session": session,
            "partners": partners_long
                .iter()
                .map(|p| Value::String(p.clone()))
                .collect::<Vec<_>>(),
        })
    }

    pub fn invite_to_call_payload(
        &self,
        callee_short: &str,
        partner_long: &[String],
        session: &str,
    ) -> Value {
        json!({
            "calleeId": id_value(callee_short),
            "callId": id_value(&self.call_id),
            "callType": self.call_type,
            "data": "",
            "session": session,
            "partners": partner_long
                .iter()
                .map(|p| Value::String(p.clone()))
                .collect::<Vec<_>>(),
            "groupId": self.group_noise_id,
        })
    }

    pub(crate) fn json_cpp(v: &Value) -> String {
        fn sort_json(v: &Value) -> Value {
            match v {
                Value::Object(m) => {
                    let mut keys: Vec<&String> = m.keys().collect();
                    keys.sort();
                    let mut out = serde_json::Map::new();
                    for k in keys {
                        out.insert(k.clone(), sort_json(&m[k]));
                    }
                    Value::Object(out)
                }
                Value::Array(a) => Value::Array(a.iter().map(sort_json).collect()),
                other => other.clone(),
            }
        }
        format!(
            "{}\n",
            serde_json::to_string(&sort_json(v)).unwrap_or_default()
        )
    }

    pub fn requestcall_payload_long(
        &self,
        type_request: u64,
        group_id_str: &str,
        partners_long: &[String],
    ) -> Value {
        let partners_arr = Value::Array(
            partners_long
                .iter()
                .map(|p| Value::String(p.clone()))
                .collect(),
        );
        let partners_cpp = Self::json_cpp(&partners_arr);
        let data = json!({
            "extraData": "",
            "groupAvatar": self.avatar,
            "groupId": group_id_str,
            "groupName": self.name,
            "maxUsers": self.max_users.max(1),
            "noiseId": partners_cpp,
        });
        json!({
            "groupId": group_id_str,
            "callId": id_value(&self.call_id),
            "typeRequest": type_request,
            "data": Self::json_cpp(&data),
            "partners": partners_cpp,
        })
    }

    pub fn request_call_payload(&self, partners_long: &[String], session: &str) -> Value {
        let group_id_str = if !self.group_noise_id.is_empty() {
            self.group_noise_id.as_str()
        } else {
            self.group_id.as_str()
        };
        let host_val = if !self.host.is_empty() {
            id_value(&self.host)
        } else {
            id_value(&self.receiver)
        };
        let partners_arr = Value::Array(
            partners_long
                .iter()
                .map(|p| Value::String(p.clone()))
                .collect(),
        );
        let inner = json!({
            "groupAvatar": self.avatar,
            "groupName": self.name,
            "hostCall": host_val,
            "maxUsers": self.max_users.max(1),
            "noiseId": partners_arr,
        });
        let rtp = if !self.media.rtp_addr_raw.is_empty() {
            self.media.rtp_addr_raw.clone()
        } else {
            self.media.servers.first().cloned().unwrap_or_default()
        };
        let rtcp = if !self.media.rtcp_addr_raw.is_empty() {
            self.media.rtcp_addr_raw.clone()
        } else {
            self.media.rtcp_servers.first().cloned().unwrap_or_default()
        };
        let data = json!({
            "codec": "",
            "data": Self::json_cpp(&inner),
            "extendData": "",
            "rtcpAddress": rtcp,
            "rtcpAddressIPv6": self.media.rtcp_addr_v6,
            "rtpAddress": rtp,
            "rtpAddressIPv6": self.media.rtp_addr_v6,
        });
        json!({
            "callId": id_value(&self.call_id),
            "callType": if self.video { 1 } else { 0 },
            "data": Self::json_cpp(&data),
            "session": session,
            "partners": Self::json_cpp(&partners_arr),
            "groupId": group_id_str,
        })
    }

    pub fn invite_payload(&self, callee_id: &str) -> Value {
        json!({
            "calleeId": id_value(callee_id),
            "callId": id_value(&self.call_id),
            "callType": self.call_type,
            "data": "",
            "session": self.media.session,
            "partners": self.partners_json(),
            "groupId": id_value(&self.group_id),
        })
    }

    pub fn cancel_payload(&self) -> Value {
        let mut p = self.answer_payload();
        if let Some(obj) = p.as_object_mut() {
            let data = json!({
                "callType": self.call_type,
                "duration": 0,
                "extraData": "",
                "groupId": id_value(&self.group_id),
            });
            obj.insert("data".to_string(), Value::String(Self::json_cpp(&data)));
        }
        p
    }

    pub fn answer_payload(&self) -> Value {
        json!({
            "calleeId": id_value(&self.host),
            "callId": id_value(&self.call_id),
            "callType": self.call_type,
            "hostCall": id_value(&self.host),
            "data": "",
            "partners": self.partners_json(),
        })
    }

    pub fn join_payload_with(&self, src_join_call: u64, muted: bool, cam_on: bool) -> Value {
        json!({
            "userId": id_value(&self.receiver),
            "callId": id_value(&self.call_id),
            "hostCall": id_value(&self.host),
            "status": 1,
            "srcJoinCall": src_join_call,
            "audioState": if muted { 1 } else { self.my_audio_state.unwrap_or(0) },
            "videoState": if cam_on { 0 } else { 1 },
            "data": "",
        })
    }

    pub fn join_payload(&self) -> Value {
        self.join_payload_with(0, false, false)
    }

    pub fn state_payload(&self) -> Value {
        json!({
            "callId": id_value(&self.call_id),
            "hostCall": id_value(&self.host),
            "callType": self.call_type,
        })
    }

    pub fn ping_payload_with(&self, call_state: u64, muted: bool, cam_on: bool) -> Value {
        json!({
            "callId": id_value(&self.call_id),
            "hostCall": id_value(&self.host),
            "userId": id_value(&self.receiver),
            "callState": call_state,
            "audioState": if muted { 1 } else { 0 },
            // Wire `videoState` is inverted relative to camera-on (0 = sending video).
            "videoState": if cam_on { 0 } else { 1 },
            "params": "",
        })
    }

    pub fn broadcast_payload(&self, call_state: u64, muted: bool, cam_on: bool) -> Value {
        self.ping_payload_with(call_state, muted, cam_on)
    }

    pub fn sharescreen_payload(&self, sharing: bool) -> Value {
        json!({
            "userId": id_value(&self.receiver),
            "callId": id_value(&self.call_id),
            "hostCall": id_value(&self.host),
            "status": if sharing { 1 } else { 0 },
            "audioState": self.my_audio_state.unwrap_or(0),
            "videoState": self.my_video_state.unwrap_or(0),
            "data": "",
        })
    }

    pub fn ping_payload(&self) -> Value {
        json!({
            "callId": id_value(&self.call_id),
            "hostCall": id_value(&self.host),
            "userId": id_value(&self.receiver),
            "callState": IN_ROOM_CALL_STATE,
            "audioState": self.my_audio_state.unwrap_or(0),
            "videoState": self.my_video_state.unwrap_or(0),
            "params": "",
        })
    }

    pub fn endcall_payload(&self) -> Value {
        self.answer_payload()
    }

    pub fn setup_steps(&self) -> Vec<(u32, Value)> {
        vec![(12436, self.answer_payload())]
    }

    pub fn probe_steps(&self) -> Vec<(u32, Value)> {
        vec![
            (12436, self.answer_payload()),
            (12043, self.join_payload()),
            (12445, self.state_payload()),
            (12097, self.ping_payload()),
            (12097, self.ping_payload()),
            (12438, self.endcall_payload()),
        ]
    }

    pub fn subtitle(&self, lang: Lang) -> String {
        let kind = if self.video {
            t(lang, "video", "video")
        } else {
            t(lang, "thoại", "voice")
        };
        let who = if self.host_name.is_empty() {
            t(
                lang,
                "Có người đang gọi nhóm",
                "Someone is starting a group call",
            )
            .to_string()
        } else {
            match lang {
                Lang::Vi => format!("{} đang gọi nhóm", self.host_name),
                Lang::En => format!("{} is starting a group call", self.host_name),
            }
        };
        if self.members > 0 {
            match lang {
                Lang::Vi => format!("{who} {kind} · {} người", self.members),
                Lang::En => format!("{who} ({kind}) · {} participants", self.members),
            }
        } else {
            match lang {
                Lang::Vi => format!("{who} {kind}"),
                Lang::En => format!("{who} ({kind})"),
            }
        }
    }

    pub fn matches_cancel(&self, ev: &Value) -> bool {
        let d = inner(ev);
        let id = scalar(d.get("id"));
        if !id.is_empty() && id == self.call_id {
            return true;
        }
        let host = scalar(d.get("hostCall"));
        id.is_empty() && !host.is_empty() && host == self.host
    }

    pub fn answered_elsewhere(&self, ev: &Value) -> bool {
        let d = inner(ev);
        let cid = scalar(d.get("callId").or_else(|| d.get("id")));
        if cid.is_empty() || cid != self.call_id {
            return false;
        }
        let from = scalar(d.get("fromId"));
        !self.receiver.is_empty() && from == self.receiver
    }

    pub fn matches_group_id(&self, gid: &str) -> bool {
        gid.is_empty()
            || self.group_id == gid
            || (!self.group_noise_id.is_empty() && self.group_noise_id == gid)
    }

    pub fn effective_group_id(&self) -> &str {
        if !self.group_noise_id.is_empty() {
            &self.group_noise_id
        } else {
            &self.group_id
        }
    }
}
