//! Realtime WebSocket connection, command framing, and reconnect loop.

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, client_async_tls_with_config, connect_async,
};

use super::codec::WsCodec;
use crate::error::{Result, ZaloApiError};

pub type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

const MAX_CLOSE_REASON_CHARS: usize = 128;

/// Metadata extracted from a WebSocket Close frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsCloseInfo {
    pub code: u16,
    pub reason: String,
}

fn is_bidi_override(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

fn strip_ansi_escapes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                // CSI: ESC [ ... <final byte 0x40..=0x7E>
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC: ESC ] ... (BEL or ST = ESC \)
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // Other 2-char ESC sequence
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Sanitizes an untrusted WebSocket close reason for safe structured logging and diagnostics.
pub fn sanitize_close_reason(raw: &str) -> String {
    let no_ansi = strip_ansi_escapes(raw);
    let mut collapsed = String::with_capacity(no_ansi.len().min(MAX_CLOSE_REASON_CHARS * 4));
    let mut pending_space = false;

    for c in no_ansi.chars() {
        if is_bidi_override(c) {
            continue;
        }
        if matches!(c, ' ' | '\t' | '\n' | '\r') || (!c.is_control() && c.is_whitespace()) {
            if !collapsed.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        if pending_space {
            collapsed.push(' ');
            pending_space = false;
        }
        collapsed.push(c);
    }

    collapsed.chars().take(MAX_CLOSE_REASON_CHARS).collect()
}

/// Result of each WebSocket read: clearly separates app events from liveness signals (Ping/Pong)
/// so the realtime loop accurately updates the half-open socket watchdog.
#[derive(Debug, Clone)]
pub enum WsPoll {
    Event(Value),
    Alive,
    Closed(Option<WsCloseInfo>),
}

pub struct WsConnection {
    stream: WsStream,
    codec: WsCodec,
}

impl WsConnection {
    fn validate_ws_url(url: &str) -> Result<()> {
        let parsed = url::Url::parse(url.trim())
            .map_err(|e| ZaloApiError::Message(format!("ws url: {e}")))?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(ZaloApiError::Message(
                "ws url: userinfo is not allowed".into(),
            ));
        }
        #[cfg(test)]
        if parsed.scheme() == "ws"
            && matches!(parsed.host_str(), Some("127.0.0.1" | "::1" | "[::1]"))
        {
            return Ok(());
        }
        if parsed.scheme() != "wss" {
            return Err(ZaloApiError::Message(
                "ws url: wss:// scheme is required".into(),
            ));
        }
        if !parsed
            .host_str()
            .is_some_and(crate::http::endpoints::has_trusted_zalo_root_domain)
        {
            return Err(ZaloApiError::Message(
                "ws url: host is not in trusted Zalo domain allowlist".into(),
            ));
        }
        Ok(())
    }

    pub async fn connect(url: &str, cookie: &str, user_agent: &str) -> Result<Self> {
        crate::ensure_tls_provider();
        Self::validate_ws_url(url)?;
        let mut req = url
            .into_client_request()
            .map_err(|e| ZaloApiError::Message(format!("ws url: {e}")))?;
        if !cookie.is_empty() {
            req.headers_mut().insert(
                "cookie",
                cookie
                    .parse()
                    .map_err(|e| ZaloApiError::Message(format!("ws cookie: {e}")))?,
            );
        }
        req.headers_mut()
            .insert("origin", "https://chat.zalo.me".parse().unwrap());
        req.headers_mut()
            .insert("referer", "https://chat.zalo.me/".parse().unwrap());
        req.headers_mut().insert(
            "user-agent",
            user_agent
                .parse()
                .map_err(|e| ZaloApiError::Message(format!("ws ua: {e}")))?,
        );
        let parsed_url = url::Url::parse(url.trim())
            .map_err(|e| ZaloApiError::Message(format!("ws url: {e}")))?;
        let (stream, _) = if crate::proxy::resolve_proxy_for_url(&parsed_url).is_some() {
            let tcp =
                crate::proxy::connect_tcp_for_url(&parsed_url, Duration::from_secs(15)).await?;
            tokio::time::timeout(
                Duration::from_secs(15),
                client_async_tls_with_config(req, tcp, None, None),
            )
            .await
            .map_err(|_| ZaloApiError::Message("ws proxy handshake timeout (15s)".into()))?
            .map_err(|e| ZaloApiError::Message(format!("ws proxy handshake: {e}")))?
        } else {
            tokio::time::timeout(Duration::from_secs(15), connect_async(req))
                .await
                .map_err(|_| ZaloApiError::Message("ws connect timeout (15s)".into()))?
                .map_err(|e| ZaloApiError::Message(format!("ws connect: {e}")))?
        };
        Ok(Self {
            stream,
            codec: WsCodec::new(),
        })
    }

    /// Sends a command formatted as `[0x01, cmd_lo, cmd_hi, sub]` + JSON (matching web client;
    /// cmd is **little-endian**: 510 -> `01 fe 01 01`, heartbeat `cmd=2, sub=1` -> `01 02 00 01`).
    pub async fn send_cmd(&mut self, cmd: u16, sub: u8, body: &str) -> Result<()> {
        let mut buf = Vec::with_capacity(4 + body.len());
        buf.extend_from_slice(&[0x01, (cmd & 0xff) as u8, (cmd >> 8) as u8, sub]);
        buf.extend_from_slice(body.as_bytes());
        self.stream
            .send(Message::Binary(buf.into()))
            .await
            .map_err(|e| ZaloApiError::Message(format!("ws send: {e}")))
    }

    /// Sends a WebSocket Ping control frame to verify link liveness and detect half-open sockets.
    pub async fn send_ping(&mut self) -> Result<()> {
        self.stream
            .send(Message::Ping(Default::default()))
            .await
            .map_err(|e| ZaloApiError::Message(format!("ws ping: {e}")))
    }

    /// Reads 1 step from the socket, returning `WsPoll::Alive` on Ping/Pong to refresh the liveness timestamp.
    pub async fn next_poll(&mut self) -> Result<WsPoll> {
        match self.stream.next().await {
            Some(Ok(Message::Binary(b))) => self.codec.decode(&b).map(WsPoll::Event),
            Some(Ok(Message::Text(t))) => {
                if let Ok(v) = serde_json::from_str::<Value>(&t) {
                    return Ok(WsPoll::Event(v));
                }
                Ok(WsPoll::Alive)
            }
            Some(Ok(Message::Ping(p))) => {
                self.stream
                    .send(Message::Pong(p))
                    .await
                    .map_err(|e| ZaloApiError::Message(format!("ws pong: {e}")))?;
                Ok(WsPoll::Alive)
            }
            Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => Ok(WsPoll::Alive),
            Some(Ok(Message::Close(frame))) => {
                let info = frame.map(|f| WsCloseInfo {
                    code: u16::from(f.code),
                    reason: sanitize_close_reason(&f.reason),
                });
                Ok(WsPoll::Closed(info))
            }
            None => Ok(WsPoll::Closed(None)),
            Some(Err(e)) => Err(ZaloApiError::Message(format!("ws: {e}"))),
        }
    }

    /// Reads the next event; `Ok(None)` when the connection closes.
    pub async fn next_event(&mut self) -> Result<Option<Value>> {
        loop {
            match self.next_poll().await? {
                WsPoll::Event(v) => return Ok(Some(v)),
                WsPoll::Alive => continue,
                WsPoll::Closed(_) => return Ok(None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ws_connection_decodes_binary() {
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            let body = serde_json::json!({"encrypt": 0, "data": "{\"x\":1}"}).to_string();
            let mut frame = vec![1u8, 2, 0, 1];
            frame.extend_from_slice(body.as_bytes());
            ws.send(Message::Binary(frame.into())).await.unwrap();
            ws.close(None).await.ok();
        });
        let mut conn = WsConnection::connect(&format!("ws://{addr}"), "a=b", "test-ua")
            .await
            .unwrap();
        let v = conn.next_event().await.unwrap().unwrap();
        assert_eq!(v["x"], 1);
        assert!(conn.next_event().await.unwrap().is_none());
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn ws_connect_rejects_cleartext_or_untrusted_hosts() {
        for bad in [
            "ws://ws.chat.zalo.me/",
            "ws://evil.example.com/",
            "wss://evil.example.com/",
            "wss://zalo.me.evil.com/",
            "wss://user@ws.chat.zalo.me/",
            "http://ws.chat.zalo.me/",
        ] {
            assert!(
                WsConnection::connect(bad, "secret=1", "ua").await.is_err(),
                "WsConnection::connect must reject {bad}"
            );
        }
        assert!(WsConnection::validate_ws_url("wss://ws1-msg.chat.zalo.me/ws").is_ok());
    }

    #[test]
    fn sanitize_close_reason_strips_controls_bidi_ansi_and_truncates() {
        let dirty = "\x1b[31m  Policy\x00\x07  \u{202E}violation\t\n\x1b]0;title\x07here  ";
        assert_eq!(sanitize_close_reason(dirty), "Policy violation here");

        let long = format!("\x1b[1m{}\u{2066}", "a".repeat(200));
        let sanitized = sanitize_close_reason(&long);
        assert_eq!(sanitized.chars().count(), MAX_CLOSE_REASON_CHARS);
        assert!(sanitized.chars().all(|c| c == 'a'));

        let utf8_long = "ă".repeat(150);
        assert_eq!(
            sanitize_close_reason(&utf8_long).chars().count(),
            MAX_CLOSE_REASON_CHARS
        );
    }

    #[tokio::test]
    async fn ws_connection_preserves_close_code_and_sanitizes_reason() {
        use tokio::net::TcpListener;
        use tokio_tungstenite::tungstenite::protocol::CloseFrame;
        use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            // RFC 6455 limits control frame payloads to 125 bytes (2-byte code + <= 123B reason).
            let dirty_reason = "\x1b[33mSession\x00 \u{202E}replaced   by\nadmin  ";
            ws.close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: dirty_reason.into(),
            }))
            .await
            .ok();
        });

        let mut conn = WsConnection::connect(&format!("ws://{addr}"), "a=b", "test-ua")
            .await
            .unwrap();
        match conn.next_poll().await.unwrap() {
            WsPoll::Closed(Some(info)) => {
                assert_eq!(info.code, 1008);
                assert_eq!(info.reason, "Session replaced by admin");
                assert!(!info.reason.contains('\x1b'));
                assert!(!info.reason.contains('\u{202E}'));
                assert!(!info.reason.contains('\0'));
            }
            other => panic!("expected WsPoll::Closed(Some(_)), got {other:?}"),
        }
        srv.await.unwrap();
    }
}
