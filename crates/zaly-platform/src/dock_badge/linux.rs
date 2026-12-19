//! Linux Unity LauncherEntry D-Bus dock badge publisher.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use futures_lite::stream::StreamExt;
use zbus::{Connection, Proxy, Variant};

use super::{
    IFACE, POLL, UNITY_NAME, app_uri, badge_state, object_path, resync_needed, should_emit,
};

pub fn start(unread: Arc<AtomicI64>) -> bool {
    std::thread::Builder::new()
        .name("dock-badge".into())
        .spawn(move || publisher_loop(unread))
        .is_ok()
}

fn publisher_loop(unread: Arc<AtomicI64>) {
    let Ok(conn) = zbus::block_on(Connection::session()) else {
        tracing::debug!("[shell] session bus unavailable — dock badge disabled");
        return;
    };
    spawn_resync_watcher(Arc::clone(&unread));

    let mut last: Option<i64> = None;
    loop {
        let count = unread.load(Ordering::SeqCst).max(0);
        if should_emit(last, count) {
            if zbus::block_on(emit_update(&conn, count)).is_err() {
                tracing::debug!("[shell] dock badge: bus disconnected — stopping publisher");
                return;
            }
            last = Some(count);
        }
        std::thread::sleep(POLL);
    }
}

fn spawn_resync_watcher(unread: Arc<AtomicI64>) {
    let _ = std::thread::Builder::new()
        .name("dock-badge-resync".into())
        .spawn(move || {
            zbus::block_on(async {
                let Ok(conn) = Connection::session().await else {
                    return;
                };
                let Ok(proxy) = Proxy::new(
                    &conn,
                    "org.freedesktop.DBus",
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                )
                .await
                else {
                    return;
                };
                let Ok(mut stream) = proxy
                    .receive_signal_with_args("NameOwnerChanged", &[(0, UNITY_NAME)])
                    .await
                else {
                    return;
                };
                while let Some(msg) = stream.next().await {
                    let gained = msg
                        .body()
                        .deserialize::<(String, String, String)>()
                        .ok()
                        .map(|(_, _old, new)| resync_needed(&new))
                        .unwrap_or(false);
                    if gained {
                        let count = unread.load(Ordering::SeqCst).max(0);
                        if emit_update(&conn, count).await.is_err() {
                            return;
                        }
                    }
                }
            });
        });
}

async fn emit_update(conn: &Connection, count: i64) -> zbus::Result<()> {
    let (count, visible) = badge_state(count);
    let mut props: HashMap<&str, Variant<'_>> = HashMap::new();
    props.insert("count", Variant::new(count));
    props.insert("count-visible", Variant::new(visible));
    conn.emit_signal(
        None::<()>,
        object_path(),
        IFACE,
        "Update",
        &(app_uri(), props),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a live session D-Bus: cargo test emit_update_live -- --ignored --nocapture"]
    fn emit_update_live_signal_roundtrip() {
        use std::time::Duration;

        let rx = std::thread::spawn(|| {
            zbus::block_on(async {
                let conn = zbus::Connection::session().await?;
                let rule = zbus::match_rule::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .interface(IFACE)
                    .member("Update")
                    .build()?;
                let mut stream = zbus::MessageStream::for_match_rule(rule, &conn, None).await?;
                let Some(Ok(msg)) = stream.next().await else {
                    return Err(zbus::Error::InputOutput(
                        std::io::Error::other("stream closed unexpectedly").into(),
                    ));
                };
                let body = msg.body();
                let (uri, props): (String, HashMap<String, Variant<'_>>) = body.deserialize()?;
                let count: i64 = props["count"].downcast_ref::<i64>()?;
                let visible: bool = props["count-visible"].downcast_ref::<bool>()?;
                Ok::<_, zbus::Error>((uri, count, visible))
            })
        });

        std::thread::sleep(Duration::from_millis(300));
        let conn = zbus::block_on(zbus::Connection::session()).expect("session bus");
        zbus::block_on(emit_update(&conn, 7)).expect("emit");

        let (uri, count, visible) = rx.join().expect("receiver alive").expect("received signal");
        assert_eq!(uri, app_uri());
        assert_eq!((count, visible), badge_state(7));
    }
}
