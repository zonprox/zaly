//! HTTP signaling protocol for voice and video calls.
//! Endpoints: `/api/voicecall/*` on host `zpw_service_map_v3.voice_call`.

use serde_json::{Value, json};

use crate::context::Context;
use crate::error::{Result, ZaloApiError};
use crate::http;

pub const OP_REQUEST_CALL: i32 = 401;
pub const OP_REQUEST: i32 = 416;
pub const OP_RING_RING: i32 = 407;
pub const OP_ANSWER_ACK: i32 = 408;
pub const OP_ANSWER: i32 = 402;
pub const OP_CANCEL: i32 = 405;
pub const OP_LOG_END_CALL: i32 = 406;
pub const OP_END_CALL: i32 = 409;
pub const OP_HOLD_REQ: i32 = 411;
pub const OP_HOLD_RESP: i32 = 412;
pub const OP_UNHOLD_REQ: i32 = 413;
pub const OP_UNHOLD_RESP: i32 = 414;

// --- Group call (VOICE_CALL domain, same voicecall host) ---
pub const OP_GROUP_REQUESTCALL: i32 = 12433;
pub const OP_GROUP_REQUEST: i32 = 12434;
pub const OP_GROUP_ADDUSER: i32 = 12435;
pub const OP_GROUP_ANSWER: i32 = 12436;
pub const OP_GROUP_CANCEL: i32 = 12437;
pub const OP_GROUP_ENDCALL: i32 = 12438;
pub const OP_GROUP_RINGRING: i32 = 12439;
pub const OP_GROUP_STATE: i32 = 12445;
pub const OP_GROUP_FINISH: i32 = 12446;
pub const OP_GROUP_NOTIFY: i32 = 12447;
pub const OP_GROUP_PING: i32 = 12097;
pub const OP_GROUP_BROADCAST: i32 = 12098;
pub const OP_GROUP_JOIN: i32 = 12043;
pub const OP_GROUP_SHARESCREEN: i32 = 12044;
pub const OP_CONF: i32 = 12006;
pub const OP_REQUEST_AUDIO2VIDEO: i32 = 12056;
pub const OP_REQUEST_SHARESCREEN: i32 = 12064;

pub fn opcode_path(op: i32) -> Option<&'static str> {
    Some(match op {
        OP_REQUEST_CALL => "/api/voicecall/requestcall",
        OP_REQUEST => "/api/voicecall/request",
        OP_RING_RING => "/api/voicecall/ringring",
        OP_ANSWER_ACK => "/api/voicecall/answerack",
        OP_ANSWER => "/api/voicecall/answer",
        OP_CANCEL => "/api/voicecall/cancel",
        OP_LOG_END_CALL => "/api/voicecall/logendcall",
        OP_END_CALL => "/api/voicecall/endcall",
        OP_HOLD_REQ => "/api/voicecall/holdreq",
        OP_HOLD_RESP => "/api/voicecall/holdresp",
        OP_UNHOLD_REQ => "/api/voicecall/unholdreq",
        OP_UNHOLD_RESP => "/api/voicecall/unholdresp",
        OP_GROUP_REQUESTCALL => "/api/voicecall/group/requestcall",
        OP_GROUP_REQUEST => "/api/voicecall/group/request",
        OP_GROUP_ADDUSER => "/api/voicecall/group/adduser",
        OP_GROUP_ANSWER => "/api/voicecall/group/answer",
        OP_GROUP_CANCEL => "/api/voicecall/group/cancel",
        OP_GROUP_ENDCALL => "/api/voicecall/group/endcall",
        OP_GROUP_RINGRING => "/api/voicecall/group/ringring",
        OP_GROUP_STATE => "/api/voicecall/group/state",
        OP_GROUP_FINISH => "/api/voicecall/group/finish",
        OP_GROUP_NOTIFY => "/api/voicecall/group/notify",
        OP_GROUP_PING => "/api/voicecall/group/ping",
        OP_GROUP_BROADCAST => "/api/voicecall/group/broadcast",
        OP_GROUP_JOIN => "/api/voicecall/group/join",
        OP_GROUP_SHARESCREEN => "/api/voicecall/group/sharescreen",
        OP_CONF => "/api/voicecall/conf",
        OP_REQUEST_AUDIO2VIDEO => "/api/voicecall/requestaudio2video",
        OP_REQUEST_SHARESCREEN => "/api/voicecall/requestsharescreen",
        _ => return None,
    })
}

/// Parameters for initiating an outgoing group call (`12433 group/requestcall`).
#[derive(Debug, Clone, Copy)]
pub struct GroupRequestCallParams<'a> {
    pub group_id: &'a str,
    pub call_id: u64,
    pub type_request: i32,
    pub partners: &'a [String],
}

/// Parameters for sending a 1-to-1 call request (`401 requestcall`).
#[derive(Debug, Clone, Copy)]
pub struct RequestCallParams<'a> {
    pub callee_id: &'a str,
    pub call_id: u64,
    pub codec: &'a str,
    pub type_request: i32,
}

/// Parameters for sending a 1-on-1 call media offer (`402 /api/voicecall/request`).
#[derive(Debug, Clone, Copy)]
pub struct SendCallRequestParams<'a> {
    pub callee_id: &'a str,
    pub call_id: u64,
    pub rtp: &'a str,
    pub rtcp: &'a str,
    pub codec: &'a str,
    pub session: &'a str,
    pub extend_data: Option<&'a str>,
}

/// Parameters for answering or declining an incoming 1-on-1 call (`/api/voicecall/answer`).
#[derive(Debug, Clone, Copy)]
pub struct AnswerCallParams<'a> {
    pub caller_id: &'a str,
    pub peer_short: u32,
    pub call_id: u64,
    pub status: i32,
    pub codec: &'a str,
    pub rtp: &'a str,
    pub rtcp: &'a str,
    pub session_id: &'a str,
    pub extend_data: Option<&'a str>,
}

/// Parameters for reporting 1-on-1 call completion (`/api/voicecall/logendcall`).
#[derive(Debug, Clone, Copy)]
pub struct LogEndCallParams<'a> {
    pub call_id: u64,
    pub partner_id: &'a str,
    pub status: i32,
    pub logdata: &'a str,
    pub duration: i64,
    pub role: i32,
}

/// Parameters for sending a group-call heartbeat (`12097`) or state broadcast (`12098`).
pub struct GroupPingParams<'a> {
    pub call_id: u64,
    pub host_call: &'a str,
    pub user_id: &'a str,
    pub call_state: u64,
    pub audio_state: u64,
    pub video_state: u64,
    pub broadcast: bool,
}

pub struct Signalling {
    pub host: String,
}

impl Signalling {
    pub fn new(service_map: &Value) -> Result<Self> {
        let host = http::resolve_host(service_map, &["voice_call"])
            .ok_or_else(|| ZaloApiError::Message("missing voice_call in service map".into()))?;
        Ok(Self { host })
    }

    async fn get(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        path: &str,
        payload: &Value,
    ) -> Result<Value> {
        http::pc_get_with_cookies(ctx, secret, &self.host, path, payload, Some(cookies)).await
    }

    pub async fn request_call(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        params: &RequestCallParams<'_>,
    ) -> Result<Value> {
        // Wire `requestcall` payload omits `srtpKey` — only `{calleeId, callId, codec, typeRequest, imei}`.
        let payload = request_call_payload(
            params.callee_id,
            params.call_id,
            params.codec,
            params.type_request,
            imei(ctx),
        );
        self.get(ctx, secret, cookies, "/api/voicecall/requestcall", &payload)
            .await
    }

    pub async fn send_request(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        params: &SendCallRequestParams<'_>,
    ) -> Result<Value> {
        let payload = send_request_payload(params, imei(ctx));
        self.get(ctx, secret, cookies, "/api/voicecall/request", &payload)
            .await
    }

    pub async fn ring_ring(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        caller_id: &str,
        call_id: u64,
    ) -> Result<Value> {
        let payload = ring_ring_payload(caller_id, call_id, imei(ctx));
        self.get(ctx, secret, cookies, "/api/voicecall/ringring", &payload)
            .await
    }

    pub async fn answer(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        params: &AnswerCallParams<'_>,
    ) -> Result<Value> {
        let payload = answer_payload(params);
        self.get(ctx, secret, cookies, "/api/voicecall/answer", &payload)
            .await
    }

    pub async fn answer_ack(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        callee_id: &str,
        call_id: u64,
    ) -> Result<Value> {
        let payload = json!({
            "calleeId": callee_id,
            "callId": call_id,
            "status": 0,
            "imei": imei(ctx),
        });
        self.get(ctx, secret, cookies, "/api/voicecall/answerack", &payload)
            .await
    }

    pub async fn cancel(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        caller_id: &str,
        call_id: u64,
        call_type: i32,
    ) -> Result<Value> {
        let payload = json!({
            "callerId": caller_id,
            "callId": call_id,
            "callType": call_type,
            "status": 0,
            "imei": imei(ctx),
        });
        self.get(ctx, secret, cookies, "/api/voicecall/cancel", &payload)
            .await
    }

    pub async fn end_call(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        uid_to: &str,
        call_id: u64,
    ) -> Result<Value> {
        let payload = json!({
            "uidTo": uid_to,
            "callId": call_id,
            "status": 3,
            "imei": imei(ctx),
        });
        self.get(ctx, secret, cookies, "/api/voicecall/endcall", &payload)
            .await
    }

    pub async fn log_end_call(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        params: &LogEndCallParams<'_>,
    ) -> Result<Value> {
        // Report call end with `status: 50`, boolean `role`, and `duration` (seconds).
        let payload = json!({
            "call_id": params.call_id,
            "partner_id": params.partner_id,
            "status": params.status,
            "logdata": params.logdata,
            "duration": params.duration,
            "role": params.role != 0,
            "imei": imei(ctx),
        });
        self.get(ctx, secret, cookies, "/api/voicecall/logendcall", &payload)
            .await
    }

    pub async fn hold(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        op: i32,
        to_id: &str,
    ) -> Result<Value> {
        let path = opcode_path(op)
            .ok_or_else(|| ZaloApiError::Message(format!("invalid hold opcode: {op}")))?;
        let payload = json!({ "toId": to_id });
        self.get(ctx, secret, cookies, path, &payload).await
    }

    /// Outgoing group call: `12433 requestcall`.
    /// `group_id` is the 18-digit conversation ID string; `partners` are long uids.
    /// `type_request`: 1 voice, 3 video.
    pub async fn group_requestcall(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        params: GroupRequestCallParams<'_>,
    ) -> Result<Value> {
        let payload = group_requestcall_payload(
            params.group_id,
            params.call_id,
            params.type_request,
            params.partners,
        );
        self.get(
            ctx,
            secret,
            cookies,
            "/api/voicecall/group/requestcall",
            &payload,
        )
        .await
    }

    /// `12434 group/request` — invite individual members.
    pub async fn group_request(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        payload: &Value,
    ) -> Result<Value> {
        self.get(
            ctx,
            secret,
            cookies,
            "/api/voicecall/group/request",
            payload,
        )
        .await
    }

    /// `12097 group/ping` + `12098 broadcast` — room heartbeat every `interval` (9000 ms).
    pub async fn group_ping(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        params: GroupPingParams<'_>,
    ) -> Result<Value> {
        let payload = group_ping_payload(
            params.call_id,
            params.host_call,
            params.user_id,
            params.call_state,
            params.audio_state,
            params.video_state,
        );
        let path = if params.broadcast {
            "/api/voicecall/group/broadcast"
        } else {
            "/api/voicecall/group/ping"
        };
        self.get(ctx, secret, cookies, path, &payload).await
    }

    /// `12438 endcall` + `12446 finish` — leave/end group room.
    pub async fn group_endcall(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        payload: &Value,
    ) -> Result<Value> {
        self.get(
            ctx,
            secret,
            cookies,
            "/api/voicecall/group/endcall",
            payload,
        )
        .await
    }

    pub async fn group_finish(
        &self,
        ctx: &Context,
        secret: &str,
        cookies: &str,
        payload: &Value,
    ) -> Result<Value> {
        self.get(ctx, secret, cookies, "/api/voicecall/group/finish", payload)
            .await
    }
}

fn imei(ctx: &Context) -> String {
    ctx.imei.clone().unwrap_or_default()
}

pub fn request_call_payload(
    callee_id: &str,
    call_id: u64,
    codec: &str,
    type_request: i32,
    imei: String,
) -> Value {
    json!({
        "calleeId": callee_id,
        "callId": call_id,
        "codec": codec,
        "type": type_request,
        "typeRequest": type_request,
        "imei": imei,
    })
}

pub fn send_request_payload(params: &SendCallRequestParams<'_>, imei: String) -> Value {
    let mut v = json!({
        "calleeId": params.callee_id,
        "rtcpAddress": params.rtcp,
        "rtpAddress": params.rtp,
        "codec": params.codec,
        "session": params.session,
        "callId": params.call_id,
        "imei": imei,
    });
    if let Some(ext) = params.extend_data {
        v["extendData"] = Value::String(ext.to_string());
        v["subCommand"] = json!(3);
    }
    v
}

pub fn ring_ring_payload(caller_id: &str, call_id: u64, imei: String) -> Value {
    json!({ "callerId": caller_id, "callId": call_id, "status": 0, "imei": imei })
}

/// Payload `12433 group/requestcall`.
pub fn group_requestcall_payload(
    group_id: &str,
    call_id: u64,
    type_request: i32,
    partners: &[String],
) -> Value {
    json!({
        "groupId": group_id,
        "callId": call_id,
        "typeRequest": type_request,
        "data": "",
        "partners": partners,
    })
}

/// Payload for `12097 group/ping` / `12098 broadcast`.
/// Server expects lowercase keys `callstate/audiostate/videostate`.
pub fn group_ping_payload(
    call_id: u64,
    host_call: &str,
    user_id: &str,
    call_state: u64,
    audio_state: u64,
    video_state: u64,
) -> Value {
    json!({
        "callId": call_id,
        "hostCall": host_call,
        "userId": user_id,
        "callstate": call_state,
        "audiostate": audio_state,
        "videostate": video_state,
        "params": "",
    })
}

/// Payload for `12446 group/finish` — logs own call end.
/// `status` 50 includes duration, 103 does not; `joinTime` = own `timeJoinCall`.
pub fn group_finish_payload(
    call_id: u64,
    call_type: u64,
    host_call: &str,
    partners: &[String],
    status: u64,
    duration: u64,
    join_time: u64,
) -> Value {
    json!({
        "callId": call_id,
        "callType": call_type,
        "data": json!({"Codec": "opus/16000/1", "Group": 1, "NewZRTC": 1, "SrtpMode": 1, "sysInfo": "zcall-engine"}).to_string(),
        "duration": duration,
        "hostCall": host_call,
        "partners": partners,
        "status": status,
        "joinTime": join_time,
    })
}

/// Body of `/api/voicecall/answer`.
///
/// Includes the full verified bidirectional field set (`sessId`, `session`, `session_id`,
/// `rtpSerIp`, `rtpIP`, `protocol`, `platform`, `reveiverId` — Zalo's exact wire spelling,
/// `minBitratePC`, `maxBitratePC`) so the server binds the media key on both legs.
pub fn answer_payload(params: &AnswerCallParams<'_>) -> Value {
    let mut v = json!({
        "callerId": params.caller_id,
        "callId": params.call_id,
        "id": params.call_id,
        "status": params.status,
        "codec": params.codec,
        "rtcpAddress": params.rtcp,
        "rtpAddress": params.rtp,
        "rtpSerIp": params.rtp,
        "rtpIP": params.rtp,
        "protocol": 3,
        "platform": 1,
        "sessId": params.session_id,
        "session": params.session_id,
        "session_id": params.session_id,
        "reveiverId": params.peer_short,
        "receiverId": params.peer_short,
        "minBitratePC": 150,
        "maxBitratePC": 800,
    });
    if let Some(ext) = params.extend_data {
        v["extendData"] = Value::String(ext.to_string());
        v["subCommand"] = json!(3);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opcode_map() {
        assert_eq!(opcode_path(401), Some("/api/voicecall/requestcall"));
        assert_eq!(opcode_path(402), Some("/api/voicecall/answer"));
        assert_eq!(opcode_path(409), Some("/api/voicecall/endcall"));
        assert_eq!(opcode_path(12433), Some("/api/voicecall/group/requestcall"));
        assert_eq!(opcode_path(12434), Some("/api/voicecall/group/request"));
        assert_eq!(opcode_path(12438), Some("/api/voicecall/group/endcall"));
        assert_eq!(opcode_path(12446), Some("/api/voicecall/group/finish"));
        assert_eq!(opcode_path(12097), Some("/api/voicecall/group/ping"));
        assert_eq!(opcode_path(12098), Some("/api/voicecall/group/broadcast"));
        assert_eq!(opcode_path(12043), Some("/api/voicecall/group/join"));
        assert_eq!(opcode_path(12044), Some("/api/voicecall/group/sharescreen"));
        assert_eq!(opcode_path(9999), None);
    }

    #[test]
    fn request_call_shape() {
        let v = request_call_payload("123", 456, "[]", 3, "imei1".into());
        assert_eq!(v["calleeId"], "123");
        assert_eq!(v["callId"], 456);
        assert_eq!(v["typeRequest"], 3);
        assert!(v.get("srtpKey").is_none());
        assert_eq!(v["imei"], "imei1");
    }

    #[test]
    fn send_request_extends() {
        let v = send_request_payload(
            &SendCallRequestParams {
                callee_id: "123",
                call_id: 456,
                rtp: "1.2.3.4:4200",
                rtcp: "1.2.3.4:4200",
                codec: "[]",
                session: "sess",
                extend_data: Some("{\"a\":1}"),
            },
            "imei1".into(),
        );
        assert_eq!(v["session"], "sess");
        assert_eq!(v["extendData"], "{\"a\":1}");
        assert!(v.get("srtpKey").is_none());
        assert_eq!(v["subCommand"], 3);
    }

    #[test]
    fn answer_shape() {
        let v = answer_payload(&AnswerCallParams {
            caller_id: "123",
            peer_short: 466795960,
            call_id: 456,
            status: 0,
            codec: "[]",
            rtp: "rtp",
            rtcp: "rtcp",
            session_id: "sess",
            extend_data: None,
        });
        assert_eq!(v["callerId"], "123");
        assert_eq!(v["callId"], 456);
        assert_eq!(v["status"], 0);
        assert_eq!(v["rtpAddress"], "rtp");
        assert_eq!(v["rtcpAddress"], "rtcp");
        assert_eq!(v["rtpSerIp"], "rtp");
        assert_eq!(v["sessId"], "sess");
        assert_eq!(v["session"], "sess");
        assert_eq!(v["session_id"], "sess");
        assert_eq!(v["reveiverId"], 466795960u32);
        assert_eq!(v["protocol"], 3);
        assert!(v.get("extendData").is_none());
    }

    #[test]
    fn service_map_host() {
        let sm = json!({"voice_call": ["https://voicecall-wpa.chat.zalo.me/"]});
        let s = Signalling::new(&sm).unwrap();
        assert_eq!(s.host, "https://voicecall-wpa.chat.zalo.me");
    }
}
