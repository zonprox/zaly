//! Active group call roster and state machine (`GroupCall`).

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::call::GroupCallMember;

use crate::group::media_info::{
    GroupMember, id_value, inner, parse_ping_response, scalar, unwrap_json,
};
use crate::group::ring::GroupRing;

/// Hard upper bound on tracked group call roster entries (`F-f53e2c6513`).
pub const MAX_GROUP_ROSTER_MEMBERS: usize = 64;

/// `callState` after `answer` enters the room before media starts.
pub const IN_ROOM_CALL_STATE: u64 = 2;
/// `callState` once the group ZRTC media stream is connected.
pub const ACTIVE_MEDIA_CALL_STATE: u64 = 3;

/// Active group call in room.
#[derive(Debug, Clone)]
pub struct GroupCall {
    pub ring: GroupRing,
    pub members: Vec<GroupMember>,
    pub started_at_ms: u64,
    pub ping_failures: u8,
}

impl GroupCall {
    pub fn new(ring: GroupRing, started_at_ms: u64) -> Self {
        let members = ring.partners.clone();
        Self {
            ring,
            members,
            started_at_ms,
            ping_failures: 0,
        }
    }

    /// Merge updated state (preserving known name/avatar). Returns `true` if anything changed.
    pub fn merge(&mut self, incoming: &[GroupMember]) -> bool {
        let mut changed = false;
        let mut idx_by_id: HashMap<String, usize> = self
            .members
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id.clone(), i))
            .collect();
        for m in incoming {
            if let Some(&idx) = idx_by_id.get(&m.id) {
                let cur = &mut self.members[idx];
                let before = cur.clone();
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
                changed |= *cur != before;
            } else if self.members.len() < MAX_GROUP_ROSTER_MEMBERS {
                let idx = self.members.len();
                self.members.push(m.clone());
                idx_by_id.insert(m.id.clone(), idx);
                changed = true;
            }
        }
        changed
    }

    /// Update from a ping response. Returns `true` if the roster changed.
    pub fn apply_ping(&mut self, data: &Value) -> bool {
        let d = inner(data);
        let sub = d.get("params").map(unwrap_json).filter(|v| v.is_object());
        let cid = {
            let top = scalar(d.get("callId").or_else(|| d.get("id")));
            if !top.is_empty() {
                top
            } else {
                sub.as_ref()
                    .map(|s| scalar(s.get("callId").or_else(|| s.get("id"))))
                    .unwrap_or_default()
            }
        };
        if !cid.is_empty() && cid != self.ring.call_id {
            return false;
        }
        let info = parse_ping_response(data);
        if info.failed {
            self.ping_failures = self.ping_failures.saturating_add(1);
            return false;
        }
        self.ping_failures = 0;
        let mut changed = self.merge(&info.members);
        if info.has_roster {
            let reported = info.num_members.unwrap_or(info.members.len() as u64) as usize;
            if reported < self.members.len() {
                let me = self.ring.receiver.clone();
                let present: HashSet<String> = info.members.iter().map(|m| m.id.clone()).collect();
                for m in self.members.iter_mut() {
                    if m.id == me || present.contains(&m.id) {
                        continue;
                    }
                    let next = if m.join_time.is_some() { 0 } else { 4 };
                    if m.call_state != Some(next) {
                        m.call_state = Some(next);
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// Merge participant list from a `group_add_user` event or `12435` response.
    pub fn apply_roster_event(&mut self, ev: &Value) -> bool {
        let d = inner(ev);
        let sub = d.get("params").map(unwrap_json).filter(|v| v.is_object());
        let cid = {
            let top = scalar(d.get("callId").or_else(|| d.get("id")));
            if !top.is_empty() {
                top
            } else {
                sub.as_ref()
                    .map(|s| scalar(s.get("callId").or_else(|| s.get("id"))))
                    .unwrap_or_default()
            }
        };
        if cid.is_empty() || cid != self.ring.call_id {
            return false;
        }
        let root = sub.as_ref().unwrap_or(d);
        let mut changed = false;
        if let Some(map) = root
            .get("mapNoiseId")
            .or_else(|| root.get("noise"))
            .and_then(Value::as_object)
        {
            let mut known_longs: HashSet<String> =
                self.ring.noise_map.iter().map(|(l, _)| l.clone()).collect();
            for (long, short) in map {
                if self.ring.noise_map.len() >= MAX_GROUP_ROSTER_MEMBERS {
                    break;
                }
                let short = scalar(Some(short));
                let long = long.trim();
                if long.is_empty() || known_longs.contains(long) {
                    continue;
                }
                self.ring.noise_map.push((long.to_string(), short));
                known_longs.insert(long.to_string());
                changed = true;
            }
        }
        if let Some(arr) = root.get("partnerInfo").and_then(Value::as_array) {
            let incoming: Vec<GroupMember> = arr
                .iter()
                .take(MAX_GROUP_ROSTER_MEMBERS)
                .filter_map(GroupMember::from_value)
                .collect();
            let mut known_ids: HashSet<String> = self.ring.partner_ids.iter().cloned().collect();
            for m in &incoming {
                if self.ring.partner_ids.len() >= MAX_GROUP_ROSTER_MEMBERS {
                    break;
                }
                if known_ids.insert(m.id.clone()) {
                    self.ring.partner_ids.push(m.id.clone());
                    changed = true;
                }
            }
            changed |= self.merge(&incoming);
            self.ring.members = self
                .ring
                .members
                .max(self.members.len())
                .min(MAX_GROUP_ROSTER_MEMBERS);
        }
        if let Some(to) = root.get("toId").and_then(Value::as_array) {
            let mut existing: HashSet<String> = self.members.iter().map(|m| m.id.clone()).collect();
            let fresh: Vec<GroupMember> = to
                .iter()
                .take(MAX_GROUP_ROSTER_MEMBERS)
                .filter_map(|v| {
                    let id = scalar(Some(v));
                    if id.is_empty() || !existing.insert(id.clone()) {
                        return None;
                    }
                    Some(GroupMember {
                        id,
                        name: String::new(),
                        avatar: String::new(),
                        call_state: Some(1),
                        audio: Some(0),
                        video: Some(0),
                        join_time: None,
                    })
                })
                .collect();
            changed |= self.merge(&fresh);
        }
        changed
    }

    pub fn apply_member_answer(&mut self, ev: &Value) -> bool {
        let d = inner(ev);
        let cid = scalar(d.get("callId").or_else(|| d.get("id")));
        if cid.is_empty() || cid != self.ring.call_id {
            return false;
        }
        let from = scalar(d.get("fromId").or_else(|| d.get("userId")));
        if from.is_empty() || (!self.ring.receiver.is_empty() && from == self.ring.receiver) {
            return false;
        }
        if self.ring.partner_ids.len() < MAX_GROUP_ROSTER_MEMBERS
            && !self.ring.partner_ids.iter().any(|x| x == &from)
        {
            self.ring.partner_ids.push(from.clone());
        }
        self.merge(&[GroupMember {
            id: from,
            name: String::new(),
            avatar: String::new(),
            call_state: Some(3),
            audio: Some(0),
            video: Some(0),
            join_time: None,
        }])
    }

    pub fn apply_member_left(&mut self, ev: &Value) -> bool {
        let d = inner(ev);
        let cid = scalar(d.get("callId").or_else(|| d.get("id")));
        if cid.is_empty() || cid != self.ring.call_id {
            return false;
        }
        let from = scalar(d.get("fromId").or_else(|| d.get("userId")));
        if from.is_empty() {
            return false;
        }
        if !self.ring.host.is_empty() && from == self.ring.host {
            return false;
        }
        if let Some(m) = self.members.iter_mut().find(|m| m.id == from) {
            if m.call_state == Some(0) {
                return false;
            }
            m.call_state = Some(0);
            m.audio = Some(1);
            m.video = Some(0);
            return true;
        }
        false
    }

    pub fn apply_broadcast(&mut self, ev: &Value) -> bool {
        self.apply_broadcast_from(ev, None)
    }

    pub fn apply_broadcast_from(&mut self, ev: &Value, outer_sender: Option<&str>) -> bool {
        let d = inner(ev);
        let cid = scalar(d.get("callId").or_else(|| d.get("id")));
        if cid.is_empty() || cid != self.ring.call_id {
            return false;
        }
        let Some(m) = GroupMember::from_value(d) else {
            return false;
        };
        let sender = outer_sender
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| scalar(d.get("fromId").or_else(|| d.get("uidFrom"))));
        if !sender.is_empty() && sender != m.id {
            return false;
        }
        self.merge(&[m])
    }

    pub fn finish_payload(&self, duration_secs: u64) -> Value {
        let me = self.ring.receiver.as_str();
        let join_time = self
            .members
            .iter()
            .find(|m| !me.is_empty() && m.id == me)
            .and_then(|m| m.join_time)
            .unwrap_or(self.started_at_ms);
        json!({
            "callId": id_value(&self.ring.call_id),
            "callType": self.ring.call_type,
            "data": json!({"Codec": "opus/16000/1", "NewZRTC": 1, "SrtpMode": 1, "sysInfo": "zcall-engine", "Group": 1}).to_string(),
            "duration": duration_secs,
            "hostCall": id_value(&self.ring.host),
            "partners": Value::Array(self.ring.partner_ids.iter().map(|p| id_value(p)).collect()),
            "status": if duration_secs > 0 { 50 } else { 103 },
            "joinTime": join_time,
        })
    }

    pub fn started_age_ms(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.started_at_ms)
    }

    pub fn domain_members(&self) -> Vec<GroupCallMember> {
        let host = self.ring.host.as_str();
        let me = self.ring.receiver.as_str();
        let rank = |m: &GroupMember| -> u8 {
            if !host.is_empty() && m.id == host {
                0
            } else if !me.is_empty() && m.id == me {
                2
            } else {
                1
            }
        };
        let mut sorted: Vec<&GroupMember> = self.members.iter().collect();
        sorted.sort_by_key(|m| rank(m));
        sorted
            .into_iter()
            .map(|m| m.to_domain_member(!me.is_empty() && m.id == me))
            .collect()
    }

    pub fn is_ended_by(&self, ev: &Value) -> bool {
        let d = inner(ev);
        let cid = scalar(d.get("callId").or_else(|| d.get("id")));
        !cid.is_empty() && cid == self.ring.call_id
    }

    pub fn set_self_media_state(&mut self, muted: bool, cam_on: bool, call_state: u64) -> bool {
        self.set_self_media_state_with_lang(muted, cam_on, call_state, Lang::Vi)
    }

    pub fn set_self_media_state_with_lang(
        &mut self,
        muted: bool,
        cam_on: bool,
        call_state: u64,
        lang: Lang,
    ) -> bool {
        let me = self.ring.receiver.as_str();
        if me.is_empty() {
            return false;
        }
        let next_audio = Some(if muted { 1 } else { 0 });
        let next_video = Some(if cam_on { 0 } else { 1 });
        let next_cs = Some(call_state);
        if let Some(cur) = self.members.iter_mut().find(|m| m.id == me) {
            let changed =
                cur.audio != next_audio || cur.video != next_video || cur.call_state != next_cs;
            cur.audio = next_audio;
            cur.video = next_video;
            cur.call_state = next_cs;
            changed
        } else {
            self.members.push(GroupMember {
                id: me.to_string(),
                name: t(lang, "Tôi", "Me").to_string(),
                avatar: String::new(),
                call_state: next_cs,
                audio: next_audio,
                video: next_video,
                join_time: Some(self.started_at_ms),
            });
            true
        }
    }
}
