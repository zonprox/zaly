//! Linux D-Bus desktop notifications (`org.freedesktop.Notifications` over a single shared `zbus` session connection).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use futures_lite::stream::StreamExt as _;
use tracing::debug;
use zalo_domain::events::SystemEvent;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::ports::platform::NotificationRequest;
use zbus::{Connection, MessageStream, Proxy, Variant, match_rule::MatchRule};

use super::{
    INCOMING_CALL_NOTIF_ID, IncomingCallAlert, NotificationEventSink, escape_freedesktop_markup,
    incoming_call_title,
};

const NOTIF_DEST: &str = "org.freedesktop.Notifications";
const NOTIF_PATH: &str = "/org/freedesktop/Notifications";
const NOTIF_IFACE: &str = "org.freedesktop.Notifications";
const MAX_PENDING_ACTIONS: usize = 64;

enum PendingAction {
    Message {
        thread_id: String,
        on_action: NotificationEventSink,
    },
    Call {
        is_group: bool,
        on_action: NotificationEventSink,
    },
}

#[derive(Default)]
struct PendingActionMap {
    map: HashMap<u32, PendingAction>,
    order: VecDeque<u32>,
}

impl PendingActionMap {
    fn insert(&mut self, id: u32, action: PendingAction) {
        if !self.map.contains_key(&id) {
            while self.map.len() >= MAX_PENDING_ACTIONS {
                if let Some(oldest) = self.order.pop_front() {
                    self.map.remove(&oldest);
                } else {
                    break;
                }
            }
            self.order.push_back(id);
        }
        self.map.insert(id, action);
    }

    fn take(&mut self, id: u32) -> Option<PendingAction> {
        self.map.remove(&id)
    }
}

/// Single-connection Linux D-Bus notification dispatcher owned by the `NotificationService` worker.
pub struct LinuxNotifier {
    conn: Option<Connection>,
    pending: Arc<Mutex<PendingActionMap>>,
    active_call_id: Option<u32>,
}

impl Default for LinuxNotifier {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxNotifier {
    pub fn new() -> Self {
        let pending = Arc::new(Mutex::new(PendingActionMap::default()));
        let conn = zbus::block_on(Connection::session()).ok();
        if let Some(ref c) = conn {
            spawn_signal_listener(c.clone(), Arc::clone(&pending));
        } else {
            debug!("[shell] session D-Bus unavailable — Linux desktop notifications disabled");
        }
        Self {
            conn,
            pending,
            active_call_id: None,
        }
    }

    pub fn show(
        &mut self,
        req: &NotificationRequest,
        lang: Lang,
        on_action: NotificationEventSink,
    ) {
        let Some(ref conn) = self.conn else {
            return;
        };
        let open_lbl = t(lang, "Mở hội thoại", "Open chat");
        let escaped_body = escape_freedesktop_markup(&req.body);
        let actions = ["default", open_lbl, "open-thread", open_lbl];
        let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
        hints.insert("category", Variant::from("im.received"));
        hints.insert("desktop-entry", Variant::from("zaly"));

        match call_notify(
            conn,
            req.dbus_id,
            &req.title,
            &escaped_body,
            &actions,
            hints,
            -1,
        ) {
            Ok(id) => {
                if let Ok(mut guard) = self.pending.lock() {
                    guard.insert(
                        id,
                        PendingAction::Message {
                            thread_id: req.thread_id.clone(),
                            on_action,
                        },
                    );
                }
            }
            Err(e) => debug!("[shell] notification D-Bus error ({e:?}) — ignored"),
        }
    }

    pub fn show_incoming_call(
        &mut self,
        lang: Lang,
        alert: IncomingCallAlert,
        on_action: NotificationEventSink,
    ) {
        let Some(ref conn) = self.conn else {
            return;
        };
        let title = incoming_call_title(lang, &alert);
        let body = escape_freedesktop_markup(t(
            lang,
            "Bấm Nghe máy hoặc Từ chối trực tiếp tại đây.",
            "Click Answer or Decline directly here.",
        ));
        let accept_lbl = t(lang, "Nghe máy", "Answer");
        let decline_lbl = t(lang, "Từ chối", "Decline");
        let actions = ["accept", accept_lbl, "decline", decline_lbl];
        let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
        hints.insert("urgency", Variant::from(2u8));
        hints.insert("category", Variant::from("call.incoming"));
        hints.insert("desktop-entry", Variant::from("zaly"));
        hints.insert("resident", Variant::from(true));

        match call_notify(
            conn,
            INCOMING_CALL_NOTIF_ID,
            &title,
            &body,
            &actions,
            hints,
            0,
        ) {
            Ok(id) => {
                self.active_call_id = Some(id);
                if let Ok(mut guard) = self.pending.lock() {
                    guard.insert(
                        id,
                        PendingAction::Call {
                            is_group: alert.is_group,
                            on_action,
                        },
                    );
                }
            }
            Err(e) => debug!("[shell] incoming call notification D-Bus error: {e:?}"),
        }
    }

    pub fn close_incoming_call(&mut self) {
        let Some(ref conn) = self.conn else {
            return;
        };
        let target_id = self.active_call_id.take().unwrap_or(INCOMING_CALL_NOTIF_ID);
        if let Ok(mut guard) = self.pending.lock() {
            guard.take(target_id);
        }
        let _ = zbus::block_on(async {
            let proxy = Proxy::new(conn, NOTIF_DEST, NOTIF_PATH, NOTIF_IFACE).await?;
            proxy.call_noreply("CloseNotification", &(target_id,)).await
        });
    }
}

fn call_notify(
    conn: &Connection,
    replaces_id: u32,
    summary: &str,
    body: &str,
    actions: &[&str],
    hints: HashMap<&str, Variant<'_>>,
    expire_timeout: i32,
) -> zbus::Result<u32> {
    zbus::block_on(async {
        let proxy = Proxy::new(conn, NOTIF_DEST, NOTIF_PATH, NOTIF_IFACE).await?;
        let id: u32 = proxy
            .call(
                "Notify",
                &(
                    "Zaly",
                    replaces_id,
                    "",
                    summary,
                    body,
                    actions,
                    hints,
                    expire_timeout,
                ),
            )
            .await?;
        Ok(id)
    })
}

fn spawn_signal_listener(conn: Connection, pending: Arc<Mutex<PendingActionMap>>) {
    let _ = std::thread::Builder::new()
        .name("zaly-notify-dbus".into())
        .spawn(move || {
            zbus::block_on(async move {
                let Ok(rule) = MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .interface(NOTIF_IFACE)
                    .path(NOTIF_PATH)
                    .build()
                else {
                    return;
                };
                let Ok(mut stream) = MessageStream::for_match_rule(rule, &conn, None).await else {
                    return;
                };
                while let Some(Ok(msg)) = stream.next().await {
                    let header = msg.header();
                    let Some(member) = header.member() else {
                        continue;
                    };
                    match member.as_str() {
                        "ActionInvoked" => {
                            if let Ok((id, action)) = msg.body().deserialize::<(u32, String)>()
                                && let Some(entry) =
                                    pending.lock().ok().and_then(|mut g| g.take(id))
                            {
                                dispatch_pending_action(entry, &action);
                            }
                        }
                        "NotificationClosed" => {
                            if let Ok((id, _reason)) = msg.body().deserialize::<(u32, u32)>()
                                && let Ok(mut g) = pending.lock()
                            {
                                g.take(id);
                            }
                        }
                        _ => {}
                    }
                }
            });
        });
}

fn dispatch_pending_action(entry: PendingAction, action: &str) {
    match entry {
        PendingAction::Message {
            thread_id,
            on_action,
        } => {
            on_action(SystemEvent::OpenThread { thread_id });
        }
        PendingAction::Call {
            is_group,
            on_action,
        } => match action {
            "accept" => {
                let ev = if is_group {
                    SystemEvent::GroupCallAccept
                } else {
                    SystemEvent::CallAccept { no_cam: false }
                };
                on_action(ev);
            }
            "decline" => {
                let ev = if is_group {
                    SystemEvent::GroupCallDecline
                } else {
                    SystemEvent::CallDecline
                };
                on_action(ev);
            }
            _ => {}
        },
    }
}
