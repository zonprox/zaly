//! Shared 1-on-1 HTTP signalling helpers (`end_call_dur`, `send_call_conf`, `audio2video`, `sharescreen`).

use serde_json::{Value, json};
use zalo_protocol::context::Context;
use zalo_protocol::http;
use zalo_protocol::voip::signalling::{LogEndCallParams, Signalling};

use crate::host::{RtcHost, SessionSnapshot};
use crate::one_to_one::manager::log;

pub(crate) struct EndCallParams<'a> {
    pub sig: &'a Signalling,
    pub ctx: &'a Context,
    pub snap: &'a SessionSnapshot,
    pub call_id: u64,
    pub peer_long: &'a str,
    pub peer_short: &'a str,
    pub duration: i64,
    pub role: i32,
}

pub(crate) async fn end_call_dur(params: EndCallParams<'_>) {
    let EndCallParams {
        sig,
        ctx,
        snap,
        call_id,
        peer_long,
        peer_short,
        duration,
        role,
    } = params;
    let target_end = if !peer_long.is_empty() {
        peer_long
    } else {
        peer_short
    };
    let r1 = sig
        .end_call(ctx, &snap.secret_key, &snap.cookies, target_end, call_id)
        .await;
    eprintln!(
        "[call] endcall -> {:?}",
        r1.map(|v| v.get("error_code").cloned().unwrap_or(Value::Null))
    );
    if duration == 0 && role == 1 {
        let r2 = sig
            .cancel(ctx, &snap.secret_key, &snap.cookies, peer_long, call_id, 1)
            .await;
        eprintln!(
            "[call] cancel -> {:?}",
            r2.map(|v| v.get("error_code").cloned().unwrap_or(Value::Null))
        );
    }
    let r3 = sig
        .log_end_call(
            ctx,
            &snap.secret_key,
            &snap.cookies,
            &LogEndCallParams {
                call_id,
                partner_id: peer_long,
                status: 50,
                logdata: "{}",
                duration,
                role,
            },
        )
        .await;
    eprintln!(
        "[call] logendcall -> {:?}",
        r3.map(|v| v.get("error_code").cloned().unwrap_or(Value::Null))
    );
}

pub(crate) fn extend_data(
    servers: &[Value],
    local_ip: &str,
    local_port: u16,
    public: Option<std::net::SocketAddr>,
    video: bool,
) -> String {
    let server_addr: Vec<Value> = servers
        .iter()
        .map(|s| {
            let get = |k: &str| s.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            json!({
                "bonus": 0.0,
                "rtp": get("rtpaddr"),
                "rtcp": get("rtcpaddr"),
                "rtpIPv6": get("rtpIPv6"),
                "rtcpIPv6": get("rtcpIPv6"),
                "tpType": 0
            })
        })
        .collect();
    let server_result: Vec<Value> = servers
        .iter()
        .map(|s| {
            let get = |k: &str| s.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            json!({
                "bonus": 0.0, "recv": 14, "rtt": 50,
                "rtp": get("rtpaddr"), "rtcp": get("rtcpaddr"),
                "rtpIPv6": get("rtpIPv6"), "rtcpIPv6": get("rtcpIPv6"),
                "spTcp": 1, "tpType": 0
            })
        })
        .collect();
    let mut p2p = vec![json!({"ip": local_ip, "port": local_port, "type": 0})];
    if let Some(p) = public {
        p2p.push(json!({"ip": p.ip().to_string(), "port": p.port(), "type": 1}));
    }
    json!({
        "callType": if video { 1 } else { 0 },
        "fecTP": 0,
        "gccAudio": 1,
        "gccEarlyCall": 0,
        "gccMode": 1,
        "gccSVLR": 1,
        "maxFT": 60,
        "newZrtc": 1,
        "numServers": 0,
        "packetMode": 2,
        "platform": 2,
        "p2p": p2p,
        "sP2P": 1,
        "select2side": 1,
        "spTcp": 1,
        // WIRE-PROTOCOL CONSTRAINT (`F-e0096bc518`): official Zalo 1-on-1 peers require `"srtcp": 0`
        // (plaintext RTCP); advertising `"srtcp": 1` breaks RTCP stats/PLI feedback. Mitigated via
        // strict UDP source validation in `RelayClient::recv_media`.
        "srtcp": 0,
        "srtpMode": 1,
        "supportCallBusy": 0,
        "supportHevcDecode": 0,
        "negoVidQual": 1,
        "tpType": 0,
        "serverAddr": server_addr,
        "serverResult": server_result,
        "video": {"codec": [{"name": "h264", "payload": 97}]}
    })
    .to_string()
}

pub(crate) fn local_ip_for(addr: std::net::SocketAddr) -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect(addr)?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "0.0.0.0".into())
}

pub(crate) async fn send_call_conf(
    sig: &Signalling,
    ctx: &Context,
    snap: &SessionSnapshot,
    peer_long: &str,
    call_id: u64,
    muted: bool,
    cam_on: bool,
) {
    let payload = json!({
        "callId": call_id,
        "calleeId": peer_long,
        "isOnCam": if cam_on { 1 } else { 0 },
        "isOnMic": if muted { 1 } else { 0 },
        "data": "",
        "imei": snap.imei,
    });
    let _ = http::pc_get_with_cookies(
        ctx,
        &snap.secret_key,
        &sig.host,
        "/api/voicecall/conf",
        &payload,
        Some(&snap.cookies),
    )
    .await;
}

pub(crate) async fn send_request_audio2video(
    host: &dyn RtcHost,
    sig: &Signalling,
    ctx: &Context,
    snap: &SessionSnapshot,
    peer_long: &str,
    call_id: u64,
    status: i32,
) {
    let payload = json!({
        "callId": call_id,
        "calleeId": peer_long,
        "toId": peer_long,
        "uidTo": peer_long,
        "status": status,
        "imei": snap.imei,
    });
    let res = http::pc_get_with_cookies(
        ctx,
        &snap.secret_key,
        &sig.host,
        "/api/voicecall/requestaudio2video",
        &payload,
        Some(&snap.cookies),
    )
    .await;
    log(
        host,
        format!(
            "requestaudio2video cid={call_id} status={status} -> {:?}",
            res.as_ref().map(|v| v.get("error_code"))
        ),
    );
}

pub(crate) async fn send_share_screen(
    host: &dyn RtcHost,
    sig: &Signalling,
    ctx: &Context,
    snap: &SessionSnapshot,
    peer_long: &str,
    call_id: u64,
    sharing: bool,
) {
    let status = if sharing { 1 } else { 0 };
    let payload = json!({
        "callId": call_id,
        "calleeId": peer_long,
        "toId": peer_long,
        "uidTo": peer_long,
        "status": status,
        "imei": snap.imei,
    });
    let res = http::pc_get_with_cookies(
        ctx,
        &snap.secret_key,
        &sig.host,
        "/api/voicecall/sharescreen",
        &payload,
        Some(&snap.cookies),
    )
    .await;
    log(
        host,
        format!(
            "sharescreen cid={call_id} status={status} -> {:?}",
            res.as_ref().map(|v| v.get("error_code"))
        ),
    );
}
