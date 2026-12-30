//! Unified, single-source-of-truth actions operating on scoped [`crate::AppRegistry`] stores.

pub mod appearance;
pub mod auth;
pub mod call;
pub mod call_devices;
mod call_devices_vbg;
pub mod call_group;
pub mod chat;
mod chat_cloud;
pub mod chat_draft;
pub mod chat_helpers;
pub mod chat_search;
pub mod chat_search_filters;
pub mod chat_send;
mod chat_send_folder;
mod chat_send_guard;
pub mod conv;
mod conv_pin;
pub mod doc_preview;
pub mod group;
pub mod media;
mod media_album;
mod media_hydrate;
mod media_storage;
mod media_voice;
pub mod message;
pub mod message_archive;
pub mod message_forward;
pub mod ocr;
pub mod picker;
pub mod privacy;
pub mod productivity;
pub mod reaction;
pub mod screenshot;
pub mod social;
pub mod sync;
pub mod updater;
pub mod wallpaper;

use std::time::Duration;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::{Lang, t};

use crate::AppRegistry;
use crate::runtime::{SessionSnapshotGuard, unix_ms};

pub fn now_ms() -> i64 {
    unix_ms()
}

pub fn lang_of(reg: &AppRegistry, cx: &AsyncApp) -> Lang {
    reg.lang_async(cx)
}

pub fn is_rate_limit_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("http 429")
        || lower.contains("429 too many requests")
        || lower.contains("rate limit")
        || lower.contains("too many requests")
}

/// Normalize technical or HTML error payloads before showing them in user-facing toasts.
pub fn sanitize_toast_message(msg: &str, error: bool, lang: Lang) -> String {
    let trimmed = msg.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if error && is_rate_limit_error(trimmed) {
        return t(
            lang,
            "Máy chủ Zalo đang giới hạn tốc độ, sẽ tự thử lại sau ít giây",
            "Zalo server is rate-limiting requests; retrying shortly",
        )
        .to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    if error
        && (lower.contains("<html")
            || lower.contains("<!doctype")
            || lower.contains("<head>")
            || lower.contains("<body>"))
    {
        return t(
            lang,
            "Máy chủ Zalo tạm thời phản hồi lỗi, vui lòng thử lại sau",
            "Zalo server returned a temporary error, please try again shortly",
        )
        .to_string();
    }
    let single_line: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() > 220 {
        let truncated: String = single_line.chars().take(219).collect();
        format!("{truncated}…")
    } else {
        single_line
    }
}

pub fn guard_valid_async(reg: &AppRegistry, guard: &SessionSnapshotGuard, cx: &AsyncApp) -> bool {
    cx.update(|cx| guard.is_valid(reg.session.read(cx)))
}

pub fn toast_async(reg: &AppRegistry, msg: impl Into<String>, error: bool, cx: &mut AsyncApp) {
    let raw = msg.into();
    let lang = reg.lang_async(cx);
    let text = sanitize_toast_message(&raw, error, lang);
    if text.is_empty() {
        return;
    }
    reg.overlay.update(cx, |o, cx| {
        o.show_toast(text, error, cx);
    });
}

pub fn toast_async_if_guard(
    reg: &AppRegistry,
    guard: &SessionSnapshotGuard,
    msg: impl Into<String>,
    error: bool,
    cx: &mut AsyncApp,
) {
    if !guard_valid_async(reg, guard, cx) {
        return;
    }
    toast_async(reg, msg, error, cx);
}

pub fn sync_unread_badge(reg: &AppRegistry, cx: &App) {
    reg.sync_unread_badge(cx);
}

pub fn sleep_ms_bg(ms: u64) -> impl std::future::Future<Output = ()> + Send {
    tokio::time::sleep(Duration::from_millis(ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_toast_message_masks_429_and_raw_html_errors() {
        let m429 = sanitize_toast_message("friends: HTTP 429 Too Many Requests", true, Lang::Vi);
        assert!(m429.contains("giới hạn tốc độ"));
        assert!(!m429.contains("429"));

        let html = sanitize_toast_message(
            "friends: <html><head><title>429</title></head><body>nginx</body></html>",
            true,
            Lang::En,
        );
        assert!(!html.contains("<html"));
        assert!(
            html.to_ascii_lowercase().contains("rate-limiting") || html.contains("temporary error")
        );

        let ok = sanitize_toast_message("Saved file.pdf", false, Lang::En);
        assert_eq!(ok, "Saved file.pdf");
    }
}
