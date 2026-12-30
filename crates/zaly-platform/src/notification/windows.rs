//! Windows native toast notifications via `notify-rust`.

use zalo_domain::i18n::{Lang, t};
use zalo_domain::ports::platform::NotificationRequest;

use super::{IncomingCallAlert, NotificationEventSink, incoming_call_title};

const WINDOWS_APP_ID: &str = "vn.muoi.zaly";

pub fn show(req: &NotificationRequest, _lang: Lang, _on_action: NotificationEventSink) {
    let _ = notify_rust::Notification::new()
        .appname("Zaly")
        .app_id(WINDOWS_APP_ID)
        .summary(&req.title)
        .body(&req.body)
        .show();
}

pub fn show_incoming_call(lang: Lang, alert: IncomingCallAlert, _on_action: NotificationEventSink) {
    let title = incoming_call_title(lang, &alert);
    let body = t(
        lang,
        "Mở cửa sổ cuộc gọi nổi để nghe máy hoặc từ chối.",
        "Open the floating call window to answer or decline.",
    );
    let _ = notify_rust::Notification::new()
        .appname("Zaly")
        .app_id(WINDOWS_APP_ID)
        .summary(&title)
        .body(body)
        .show();
}

pub fn close_incoming_call() {}
