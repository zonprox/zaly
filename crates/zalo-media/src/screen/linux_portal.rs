//! Native Linux ScreenCast portal over D-Bus (`org.freedesktop.portal.ScreenCast`)
//! using `zbus` (zero `libpipewire` C dependency), with `ffmpeg -f x11grab` fallback.

use std::collections::HashMap;
use std::os::unix::io::OwnedFd;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_lite::StreamExt;
use zbus::zvariant::DynamicType;
use zbus::{
    Connection, ObjectPath, OwnedFd as ZOwnedFd, OwnedObjectPath, OwnedVariant as OwnedValue,
    Variant as Value,
};

use crate::error::MediaError;
use crate::video::VideoCapture;

/// Typed error classifying Linux `xdg-desktop-portal` ScreenCast failures.
///
/// Only [`PortalError::Unavailable`] permits falling back to unprompted X11 capture.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PortalError {
    #[error("ScreenCast portal unavailable: {0}")]
    Unavailable(String),
    #[error("screen selection cancelled")]
    Cancelled,
    #[error("timed out waiting for screen selection")]
    TimedOut,
    #[error("Portal ScreenCast rejected (code={0})")]
    Rejected(u32),
    #[error("no screen source selected")]
    EmptySelection,
    #[error("PipeWire screen stream failed: {0}")]
    PipeWire(String),
    #[error("ScreenCast portal protocol error: {0}")]
    Protocol(String),
}

impl From<PortalError> for MediaError {
    fn from(err: PortalError) -> Self {
        Self::ScreenCapture(err.to_string())
    }
}

/// Only fall back to `x11grab` when the portal daemon/interface itself is unavailable.
pub fn should_fallback_to_x11(err: &PortalError) -> bool {
    matches!(err, PortalError::Unavailable(_))
}

fn classify_dbus_unavailable_name(name: &str, detail: &str) -> PortalError {
    if matches!(
        name,
        "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownObject"
            | "org.freedesktop.DBus.Error.UnknownMethod"
    ) {
        PortalError::Unavailable(detail.to_string())
    } else {
        PortalError::Protocol(format!("ScreenCast.CreateSession: {name}: {detail}"))
    }
}

fn classify_create_session_dbus_error(err: &zbus::Error) -> PortalError {
    match err {
        zbus::Error::InterfaceNotFound | zbus::Error::Address(_) | zbus::Error::Handshake(_) => {
            PortalError::Unavailable(err.to_string())
        }
        zbus::Error::MethodError(name, detail, _) => classify_dbus_unavailable_name(
            name.as_str(),
            detail.as_deref().unwrap_or("portal method unavailable"),
        ),
        zbus::Error::FDO(fdo_err) => match fdo_err.as_ref() {
            zbus::fdo::Error::ServiceUnknown(_)
            | zbus::fdo::Error::NameHasNoOwner(_)
            | zbus::fdo::Error::UnknownInterface(_)
            | zbus::fdo::Error::UnknownObject(_)
            | zbus::fdo::Error::UnknownMethod(_) => PortalError::Unavailable(fdo_err.to_string()),
            _ => PortalError::Protocol(format!("ScreenCast.CreateSession: {fdo_err}")),
        },
        other => PortalError::Protocol(format!("ScreenCast.CreateSession: {other}")),
    }
}

static REQ_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct PortalCastSession {
    pub node_id: u32,
    pub pipewire_fd: Option<OwnedFd>,
    session_path: OwnedObjectPath,
    conn: Connection,
}

impl PortalCastSession {
    pub fn take_fd(&mut self) -> Option<OwnedFd> {
        self.pipewire_fd.take()
    }

    pub async fn close(self) {
        close_session_handle(&self.conn, &self.session_path).await;
    }
}

async fn close_session_handle(conn: &Connection, session_path: &OwnedObjectPath) {
    let _ = conn
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            session_path.as_str(),
            Some("org.freedesktop.portal.Session"),
            "Close",
            &(),
        )
        .await;
}

fn unique_token(prefix: &str) -> String {
    let n = REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("zaly_{prefix}_{}_{n}", std::process::id())
}

fn sender_token(conn: &Connection) -> Result<String, PortalError> {
    let name = conn
        .unique_name()
        .ok_or_else(|| PortalError::Protocol("D-Bus connection missing unique_name".into()))?;
    Ok(name.as_str().trim_start_matches(':').replace('.', "_"))
}

async fn call_portal_request<B: serde::Serialize + DynamicType>(
    conn: &Connection,
    token: &str,
    method: &str,
    body: &B,
) -> Result<HashMap<String, OwnedValue>, PortalError> {
    let sender = sender_token(conn)?;
    let req_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let req_obj = ObjectPath::try_from(req_path.as_str())
        .map_err(|e| PortalError::Protocol(format!("portal request path: {e}")))?;
    let proxy = zbus::Proxy::new(
        conn,
        "org.freedesktop.portal.Desktop",
        req_obj,
        "org.freedesktop.portal.Request",
    )
    .await
    .map_err(|e| PortalError::Protocol(format!("portal proxy: {e}")))?;

    let mut stream = proxy
        .receive_signal("Response")
        .await
        .map_err(|e| PortalError::Protocol(format!("subscribe Response signal: {e}")))?;

    conn.call_method(
        Some("org.freedesktop.portal.Desktop"),
        "/org/freedesktop/portal/desktop",
        Some("org.freedesktop.portal.ScreenCast"),
        method,
        body,
    )
    .await
    .map_err(|e| {
        if method == "CreateSession" {
            classify_create_session_dbus_error(&e)
        } else {
            PortalError::Protocol(format!("ScreenCast.{method}: {e}"))
        }
    })?;

    let sig = match tokio::time::timeout(std::time::Duration::from_secs(120), stream.next()).await {
        Ok(Some(sig)) => sig,
        Ok(None) => {
            return Err(PortalError::Protocol("portal closed connection".into()));
        }
        Err(_) => {
            // Close pending portal request so the screen picker dialog dismisses automatically on timeout.
            let _ = proxy.call_method("Close", &()).await;
            return Err(PortalError::TimedOut);
        }
    };

    let (code, results): (u32, HashMap<String, OwnedValue>) = sig
        .body()
        .deserialize()
        .map_err(|e| PortalError::Protocol(format!("decode Response {method}: {e}")))?;
    match code {
        0 => Ok(results),
        1 => Err(PortalError::Cancelled),
        other => Err(PortalError::Rejected(other)),
    }
}

/// Open a `xdg-desktop-portal` ScreenCast stream with typed error classification.
pub async fn open_portal_stream_typed() -> Result<PortalCastSession, PortalError> {
    let conn = Connection::session()
        .await
        .map_err(|e| PortalError::Unavailable(format!("connect D-Bus session: {e}")))?;

    // 1) CreateSession
    let req_tok = unique_token("create");
    let sess_tok = unique_token("sess");
    let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
    create_opts.insert("handle_token", Value::from(req_tok.as_str()));
    create_opts.insert("session_handle_token", Value::from(sess_tok.as_str()));
    let create_res = call_portal_request(&conn, &req_tok, "CreateSession", &(create_opts,)).await?;
    let sess_str = create_res
        .get("session_handle")
        .and_then(|v| <&str>::try_from(v).ok())
        .map(str::to_string)
        .ok_or_else(|| PortalError::Protocol("portal response missing session_handle".into()))?;
    let session_path = OwnedObjectPath::try_from(sess_str.as_str())
        .map_err(|e| PortalError::Protocol(format!("invalid session_handle: {e}")))?;

    // 2) SelectSources: Monitor(1) | Window(2), single source, cursor Embedded(2)
    let sel_tok = unique_token("select");
    let mut sel_opts: HashMap<&str, Value<'_>> = HashMap::new();
    sel_opts.insert("handle_token", Value::from(sel_tok.as_str()));
    sel_opts.insert("types", Value::from(3u32));
    sel_opts.insert("multiple", Value::from(false));
    sel_opts.insert("cursor_mode", Value::from(2u32));
    if let Err(e) = call_portal_request(
        &conn,
        &sel_tok,
        "SelectSources",
        &(session_path.as_ref(), sel_opts),
    )
    .await
    {
        close_session_handle(&conn, &session_path).await;
        return Err(e);
    }

    // 3) Start -> open OS-native screen/window picker
    let start_tok = unique_token("start");
    let mut start_opts: HashMap<&str, Value<'_>> = HashMap::new();
    start_opts.insert("handle_token", Value::from(start_tok.as_str()));
    let start_res = match call_portal_request(
        &conn,
        &start_tok,
        "Start",
        &(session_path.as_ref(), "", start_opts),
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            close_session_handle(&conn, &session_path).await;
            return Err(e);
        }
    };

    let (node_id, pipewire_fd) =
        match open_pipewire_from_start(&conn, &session_path, &start_res).await {
            Ok(v) => v,
            Err(e) => {
                close_session_handle(&conn, &session_path).await;
                return Err(e);
            }
        };

    Ok(PortalCastSession {
        node_id,
        pipewire_fd: Some(pipewire_fd),
        session_path,
        conn,
    })
}

pub async fn open_portal_stream() -> Result<PortalCastSession, MediaError> {
    open_portal_stream_typed().await.map_err(Into::into)
}

async fn open_pipewire_from_start(
    conn: &Connection,
    session_path: &OwnedObjectPath,
    start_res: &HashMap<String, OwnedValue>,
) -> Result<(u32, OwnedFd), PortalError> {
    let streams_val = start_res
        .get("streams")
        .ok_or_else(|| PortalError::Protocol("portal response missing streams".into()))?;
    let streams: Vec<(u32, HashMap<String, OwnedValue>)> = TryFrom::try_from(
        streams_val
            .try_clone()
            .map_err(|e| PortalError::Protocol(format!("clone streams: {e}")))?,
    )
    .map_err(|e| PortalError::Protocol(format!("parse portal streams: {e}")))?;
    let node_id = streams
        .first()
        .map(|(id, _)| *id)
        .ok_or(PortalError::EmptySelection)?;

    // 4) OpenPipeWireRemote -> obtain PipeWire fd
    let pw_opts: HashMap<&str, Value<'_>> = HashMap::new();
    let reply = conn
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.ScreenCast"),
            "OpenPipeWireRemote",
            &(session_path.as_ref(), pw_opts),
        )
        .await
        .map_err(|e| PortalError::PipeWire(format!("OpenPipeWireRemote: {e}")))?;
    let zfd: ZOwnedFd = reply
        .body()
        .deserialize()
        .map_err(|e| PortalError::PipeWire(format!("decode PipeWire fd: {e}")))?;
    let pipewire_fd: OwnedFd = zfd.into();
    Ok((node_id, pipewire_fd))
}

/// Start Linux screen capture via `xdg-desktop-portal` + PipeWire, falling back to `x11grab`
/// ONLY when the portal daemon/interface itself is unavailable.
pub async fn start_portal_or_x11(
    max_width: u32,
    fps: u32,
) -> Result<(VideoCapture, Option<PortalCastSession>), MediaError> {
    match open_portal_stream_typed().await {
        Ok(mut portal) => {
            if let Some(fd) = portal.take_fd() {
                match VideoCapture::start_screen_pipewire(fd, portal.node_id, max_width, fps) {
                    Ok(cap) => Ok((cap, Some(portal))),
                    Err(e) => {
                        portal.close().await;
                        Err(e.into())
                    }
                }
            } else {
                portal.close().await;
                Err(
                    PortalError::PipeWire("portal stream did not return a PipeWire fd".into())
                        .into(),
                )
            }
        }
        Err(portal_err) => {
            if !should_fallback_to_x11(&portal_err) {
                return Err(portal_err.into());
            }
            let cap = VideoCapture::start_screen_x11(max_width, fps)?;
            Ok((cap, None))
        }
    }
}

/// Start X11 screen capture directly (`ffmpeg -f x11grab`).
pub fn start_x11_capture(max_width: u32, fps: u32) -> Result<VideoCapture, MediaError> {
    VideoCapture::start_screen_x11(max_width, fps).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_token_is_monotonic_and_prefixed() {
        let a = unique_token("create");
        let b = unique_token("create");
        assert!(a.starts_with("zaly_create_"));
        assert_ne!(a, b);
    }

    #[test]
    fn only_unavailable_portal_error_allows_x11_fallback() {
        assert!(should_fallback_to_x11(&PortalError::Unavailable(
            "no dbus".into()
        )));
        assert!(!should_fallback_to_x11(&PortalError::Cancelled));
        assert!(!should_fallback_to_x11(&PortalError::TimedOut));
        assert!(!should_fallback_to_x11(&PortalError::Rejected(2)));
        assert!(!should_fallback_to_x11(&PortalError::EmptySelection));
        assert!(!should_fallback_to_x11(&PortalError::PipeWire(
            "bad fd".into()
        )));
        assert!(!should_fallback_to_x11(&PortalError::Protocol(
            "missing session_handle".into()
        )));

        assert!(matches!(
            classify_dbus_unavailable_name("org.freedesktop.DBus.Error.ServiceUnknown", "missing"),
            PortalError::Unavailable(_)
        ));
        assert!(matches!(
            classify_dbus_unavailable_name(
                "org.freedesktop.DBus.Error.UnknownInterface",
                "no iface"
            ),
            PortalError::Unavailable(_)
        ));
        assert!(matches!(
            classify_dbus_unavailable_name("org.freedesktop.DBus.Error.AccessDenied", "denied"),
            PortalError::Protocol(_)
        ));
    }
}
