//! Linux D-Bus desktop notifications (`org.freedesktop.Notifications` over a single shared
//! auto-recovering `zbus` session connection with Wayland `ActivationToken` capture).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
const MAX_ACTIVATION_TOKENS: usize = 64;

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
    tokens: HashMap<u32, String>,
    token_order: VecDeque<u32>,
    active_call_id: Option<u32>,
}

impl PendingActionMap {
    fn insert(&mut self, id: u32, action: PendingAction) {
        if !self.map.contains_key(&id) {
            while self.map.len() >= MAX_PENDING_ACTIONS {
                if let Some(oldest) = self.order.pop_front() {
                    self.map.remove(&oldest);
                    self.tokens.remove(&oldest);
                } else {
                    break;
                }
            }
            self.order.push_back(id);
        }
        self.map.insert(id, action);
    }

    fn record_activation_token(&mut self, id: u32, token: String) {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return;
        }
        if !self.tokens.contains_key(&id) {
            while self.tokens.len() >= MAX_ACTIVATION_TOKENS {
                if let Some(oldest) = self.token_order.pop_front() {
                    self.tokens.remove(&oldest);
                } else {
                    break;
                }
            }
            self.token_order.push_back(id);
        }
        self.tokens.insert(id, trimmed.to_string());
    }

    fn take_token(&mut self, id: u32) -> Option<String> {
        self.tokens.remove(&id)
    }

    fn remove(&mut self, id: u32) -> Option<PendingAction> {
        self.tokens.remove(&id);
        if self.active_call_id == Some(id) {
            self.active_call_id = None;
        }
        self.map.remove(&id)
    }

    /// Dispatch a notification action while keeping incoming call action buttons alive when the
    /// user accidentally clicks the notification body (`"default"`).
    fn handle_action_invoked(&mut self, id: u32, action: &str) {
        let token = self.take_token(id);
        let is_call_body_click = matches!(
            self.map.get(&id),
            Some(PendingAction::Call { .. }) if action != "accept" && action != "decline"
        );
        if is_call_body_click {
            if let Some(PendingAction::Call { on_action, .. }) = self.map.get(&id) {
                let sink = Arc::clone(on_action);
                sink(SystemEvent::ShowMainWindow);
            }
            return;
        }
        if let Some(entry) = self.remove(id) {
            dispatch_pending_action(entry, action, token);
        }
    }
}

/// Shared, auto-recovering Linux D-Bus notification dispatcher owned by `NotificationService`.
pub struct LinuxNotifier {
    conn: Arc<Mutex<Option<Connection>>>,
    pending: Arc<Mutex<PendingActionMap>>,
}

impl Default for LinuxNotifier {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxNotifier {
    pub fn new() -> Self {
        let pending = Arc::new(Mutex::new(PendingActionMap::default()));
        let initial_conn = zbus::block_on(Connection::session()).ok();
        if initial_conn.is_none() {
            debug!("[shell] session D-Bus unavailable — Linux desktop notifications will retry");
        }
        let conn = Arc::new(Mutex::new(initial_conn));
        spawn_signal_listener(Arc::clone(&conn), Arc::clone(&pending));
        Self { conn, pending }
    }

    fn ensure_connection(&self) -> Option<Connection> {
        if let Ok(guard) = self.conn.lock()
            && let Some(ref c) = *guard
        {
            return Some(c.clone());
        }
        let fresh = zbus::block_on(Connection::session()).ok()?;
        if let Ok(mut guard) = self.conn.lock() {
            *guard = Some(fresh.clone());
        }
        Some(fresh)
    }

    fn invalidate_connection(&self) {
        if let Ok(mut guard) = self.conn.lock() {
            *guard = None;
        }
    }

    pub fn show(
        &mut self,
        req: &NotificationRequest,
        lang: Lang,
        on_action: NotificationEventSink,
    ) {
        let Some(conn) = self.ensure_connection() else {
            return;
        };
        let open_lbl = t(lang, "Mở hội thoại", "Open chat");
        let escaped_body = escape_freedesktop_markup(&req.body);
        let actions = ["default", open_lbl, "open-thread", open_lbl];
        let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
        hints.insert("category", Variant::from("im.received"));
        hints.insert("desktop-entry", Variant::from("zaly"));

        match call_notify(
            &conn,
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
            Err(e) => {
                debug!("[shell] notification D-Bus error ({e:?}) — resetting connection");
                self.invalidate_connection();
            }
        }
    }

    pub fn show_incoming_call(
        &mut self,
        lang: Lang,
        alert: IncomingCallAlert,
        on_action: NotificationEventSink,
    ) {
        let Some(conn) = self.ensure_connection() else {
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

        let replaces = self
            .pending
            .lock()
            .ok()
            .and_then(|g| g.active_call_id)
            .unwrap_or(INCOMING_CALL_NOTIF_ID);

        match call_notify(&conn, replaces, &title, &body, &actions, hints, 0) {
            Ok(id) => {
                if let Ok(mut guard) = self.pending.lock() {
                    guard.active_call_id = Some(id);
                    guard.insert(
                        id,
                        PendingAction::Call {
                            is_group: alert.is_group,
                            on_action,
                        },
                    );
                }
            }
            Err(e) => {
                debug!("[shell] incoming call notification D-Bus error: {e:?}");
                self.invalidate_connection();
            }
        }
    }

    pub fn close_incoming_call(&mut self) {
        let target_id = self
            .pending
            .lock()
            .ok()
            .map(|mut g| {
                let id = g.active_call_id.take().unwrap_or(INCOMING_CALL_NOTIF_ID);
                g.remove(id);
                id
            })
            .unwrap_or(INCOMING_CALL_NOTIF_ID);
        let Some(conn) = self.ensure_connection() else {
            return;
        };
        let res = zbus::block_on(async {
            let proxy = Proxy::new(&conn, NOTIF_DEST, NOTIF_PATH, NOTIF_IFACE).await?;
            proxy.call_noreply("CloseNotification", &(target_id,)).await
        });
        if res.is_err() {
            self.invalidate_connection();
        }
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

fn spawn_signal_listener(
    shared_conn: Arc<Mutex<Option<Connection>>>,
    pending: Arc<Mutex<PendingActionMap>>,
) {
    let _ = std::thread::Builder::new()
        .name("zaly-notify-dbus".into())
        .spawn(move || {
            let mut backoff_ms = 500u64;
            loop {
                let conn = {
                    let existing = shared_conn.lock().ok().and_then(|g| g.clone());
                    match existing {
                        Some(c) => Some(c),
                        None => match zbus::block_on(Connection::session()) {
                            Ok(fresh) => {
                                if let Ok(mut g) = shared_conn.lock() {
                                    *g = Some(fresh.clone());
                                }
                                Some(fresh)
                            }
                            Err(_) => None,
                        },
                    }
                };

                let Some(conn) = conn else {
                    std::thread::sleep(Duration::from_millis(backoff_ms));
                    backoff_ms = (backoff_ms * 2).min(15_000);
                    continue;
                };

                let ok = zbus::block_on(async {
                    let Ok(rule) = MatchRule::builder()
                        .msg_type(zbus::message::Type::Signal)
                        .interface(NOTIF_IFACE)
                        .path(NOTIF_PATH)
                        .build()
                    else {
                        return false;
                    };
                    let Ok(mut stream) = MessageStream::for_match_rule(rule, &conn, None).await
                    else {
                        return false;
                    };
                    backoff_ms = 500;
                    while let Some(item) = stream.next().await {
                        let Ok(msg) = item else {
                            break;
                        };
                        let header = msg.header();
                        let Some(member) = header.member() else {
                            continue;
                        };
                        match member.as_str() {
                            "ActivationToken" => {
                                if let Ok((id, token)) = msg.body().deserialize::<(u32, String)>()
                                    && let Ok(mut g) = pending.lock()
                                {
                                    g.record_activation_token(id, token);
                                }
                            }
                            "ActionInvoked" => {
                                if let Ok((id, action)) = msg.body().deserialize::<(u32, String)>()
                                    && let Ok(mut g) = pending.lock()
                                {
                                    g.handle_action_invoked(id, &action);
                                }
                            }
                            "NotificationClosed" => {
                                if let Ok((id, _reason)) = msg.body().deserialize::<(u32, u32)>()
                                    && let Ok(mut g) = pending.lock()
                                {
                                    g.remove(id);
                                }
                            }
                            _ => {}
                        }
                    }
                    true
                });

                // Clear stale handle so the next iteration establishes a fresh session bus connection.
                if let Ok(mut g) = shared_conn.lock() {
                    *g = None;
                }
                if ok {
                    backoff_ms = 500;
                }
                std::thread::sleep(Duration::from_millis(backoff_ms));
                backoff_ms = (backoff_ms * 2).min(15_000);
            }
        });
}

fn dispatch_pending_action(entry: PendingAction, action: &str, activation_token: Option<String>) {
    match entry {
        PendingAction::Message {
            thread_id,
            on_action,
        } => {
            on_action(SystemEvent::OpenThread {
                thread_id,
                activation_token,
            });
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn call_body_click_preserves_answer_and_decline_actions() {
        let events = Arc::new(Mutex::new(Vec::<SystemEvent>::new()));
        let events_sink = Arc::clone(&events);
        let sink: NotificationEventSink = Arc::new(move |ev| {
            events_sink.lock().unwrap().push(ev);
        });

        let mut map = PendingActionMap {
            active_call_id: Some(42),
            ..Default::default()
        };
        map.insert(
            42,
            PendingAction::Call {
                is_group: false,
                on_action: sink,
            },
        );

        // Clicking the notification body (`default`) brings main window forward WITHOUT removing call actions.
        map.handle_action_invoked(42, "default");
        assert!(map.map.contains_key(&42));
        assert_eq!(map.active_call_id, Some(42));

        // Clicking Answer immediately afterward still succeeds and consumes the call entry.
        map.handle_action_invoked(42, "accept");
        assert!(!map.map.contains_key(&42));
        assert_eq!(map.active_call_id, None);

        let recorded = events.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0], SystemEvent::ShowMainWindow);
        assert_eq!(recorded[1], SystemEvent::CallAccept { no_cam: false });
    }

    #[test]
    fn activation_token_attaches_to_open_thread_event() {
        let captured = Arc::new(Mutex::new(None::<SystemEvent>));
        let count = Arc::new(AtomicUsize::new(0));
        let cap_c = Arc::clone(&captured);
        let cnt_c = Arc::clone(&count);
        let sink: NotificationEventSink = Arc::new(move |ev| {
            cnt_c.fetch_add(1, Ordering::SeqCst);
            *cap_c.lock().unwrap() = Some(ev);
        });

        let mut map = PendingActionMap::default();
        map.insert(
            99,
            PendingAction::Message {
                thread_id: "t123".into(),
                on_action: sink,
            },
        );
        map.record_activation_token(99, "xdg-token-abc".into());
        map.handle_action_invoked(99, "default");

        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(
            captured.lock().unwrap().clone(),
            Some(SystemEvent::OpenThread {
                thread_id: "t123".into(),
                activation_token: Some("xdg-token-abc".into()),
            })
        );
    }
}
