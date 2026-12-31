//! Desktop notifications filtering, deduplication, and cross-platform dispatch.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, SyncSender};

use zalo_domain::events::SystemEvent;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::ShellSettings;
use zalo_domain::ports::platform::{IncomingNotification, NotificationRequest};

use crate::sound::SoundService;

/// Maximum entries retained in `FilterState::seen` to prevent unbounded memory growth.
pub const MAX_FILTER_SEEN: usize = 512;
/// Maximum tracked threads in `FilterState` per-thread rate-limit maps.
pub const MAX_FILTER_THREADS: usize = 512;
/// Bounded queue depth for the background desktop notification worker thread.
pub const MAX_NOTIF_QUEUE: usize = 16;

/// Dedupe window: duplicate `(thread, body)` within this interval is dropped.
pub const DEDUPE_WINDOW_MS: i64 = 15_000;
/// Per-thread cooldown between two consecutive notifications.
pub const THREAD_COOLDOWN_MS: i64 = 3_000;
/// Queued message count within cooldown to trigger a summary notification.
pub const BURST_LIMIT: u32 = 5;
/// Minimum interval between two summary notifications for the same thread.
pub const SUMMARY_MIN_INTERVAL_MS: i64 = 20_000;
/// Minimum debounce between incoming message sounds (1.5 s).
pub const SOUND_DEBOUNCE_MS: i64 = 1_500;
/// Fixed D-Bus ID for critical incoming call banners.
pub const INCOMING_CALL_NOTIF_ID: u32 = 0x5A4C_CA11;

/// Metadata for an incoming call desktop notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingCallAlert {
    pub call_id: String,
    pub caller: String,
    pub video: bool,
    pub is_group: bool,
}

/// Callback sink invoked when a user clicks a desktop notification or call action button.
pub type NotificationEventSink = Arc<dyn Fn(SystemEvent) + Send + Sync>;

/// Pure notification filter/dedupe/burst-coalescing state machine (no OS/D-Bus dependency).
#[derive(Debug, Default)]
pub struct FilterState {
    seen: HashMap<(String, String), i64>,
    seen_order: VecDeque<(String, String)>,
    last_prune_ms: i64,
    thread_last_fire: HashMap<String, i64>,
    thread_pending: HashMap<String, u32>,
    thread_summary_fire: HashMap<String, i64>,
    thread_order: VecDeque<String>,
}

impl FilterState {
    fn touch_thread_capacity(&mut self, thread_id: &str) {
        if self.thread_last_fire.contains_key(thread_id)
            || self.thread_pending.contains_key(thread_id)
            || self.thread_summary_fire.contains_key(thread_id)
        {
            return;
        }
        while self.thread_order.len() >= MAX_FILTER_THREADS {
            let Some(oldest) = self.thread_order.pop_front() else {
                break;
            };
            self.thread_last_fire.remove(&oldest);
            self.thread_pending.remove(&oldest);
            self.thread_summary_fire.remove(&oldest);
        }
        self.thread_order.push_back(thread_id.to_string());
    }

    fn record_seen(&mut self, key: (String, String), now_ms: i64) {
        if now_ms.saturating_sub(self.last_prune_ms) >= DEDUPE_WINDOW_MS {
            self.last_prune_ms = now_ms;
            self.seen
                .retain(|_, ts| now_ms.saturating_sub(*ts) < DEDUPE_WINDOW_MS * 4);
            self.seen_order.retain(|k| self.seen.contains_key(k));
        }
        if !self.seen.contains_key(&key) {
            while self.seen.len() >= MAX_FILTER_SEEN {
                let Some(oldest) = self.seen_order.pop_front() else {
                    self.seen.clear();
                    break;
                };
                self.seen.remove(&oldest);
            }
            self.seen_order.push_back(key.clone());
        }
        self.seen.insert(key, now_ms);
    }

    /// Decide whether `msg` should produce a desktop notification at `now_ms`.
    pub fn decide(
        &mut self,
        cfg: &ShellSettings,
        focused: bool,
        msg: &IncomingNotification,
        now_ms: i64,
    ) -> Option<NotificationRequest> {
        if !cfg.notifications || msg.mine || msg.muted || (focused && !cfg.notify_when_focused) {
            return None;
        }
        let body = notification_body(msg);
        if body.is_empty() && msg.thread_name.is_empty() && msg.sender.is_empty() {
            return None;
        }

        let key = (
            msg.thread_id.clone(),
            body.chars().take(80).collect::<String>(),
        );
        if let Some(&last) = self.seen.get(&key)
            && now_ms.saturating_sub(last) < DEDUPE_WINDOW_MS
        {
            return None;
        }
        self.record_seen(key, now_ms);
        self.touch_thread_capacity(&msg.thread_id);

        let last_fire = self
            .thread_last_fire
            .get(&msg.thread_id)
            .copied()
            .unwrap_or(i64::MIN / 2);
        let pending = self
            .thread_pending
            .get(&msg.thread_id)
            .copied()
            .unwrap_or(0);
        let since = now_ms.saturating_sub(last_fire);

        let lang = Lang::from_code(&cfg.lang);

        if since >= THREAD_COOLDOWN_MS {
            self.thread_last_fire.insert(msg.thread_id.clone(), now_ms);
            self.thread_pending.insert(msg.thread_id.clone(), 0);
            let title = notification_title_for(msg, lang);
            let shown_body = if cfg.notify_hide_preview {
                t(lang, "Bạn có tin nhắn mới", "You have a new message").to_string()
            } else {
                body_or_fallback(&body, lang)
            };
            return Some(NotificationRequest {
                title,
                body: shown_body,
                thread_id: msg.thread_id.clone(),
                dbus_id: dbus_id(&msg.thread_id, &body),
                is_summary: false,
            });
        }

        let n = pending + 1;
        self.thread_pending.insert(msg.thread_id.clone(), n);
        let last_summary = self
            .thread_summary_fire
            .get(&msg.thread_id)
            .copied()
            .unwrap_or(i64::MIN / 2);
        if n >= BURST_LIMIT && now_ms.saturating_sub(last_summary) >= SUMMARY_MIN_INTERVAL_MS {
            self.thread_last_fire.insert(msg.thread_id.clone(), now_ms);
            self.thread_summary_fire
                .insert(msg.thread_id.clone(), now_ms);
            self.thread_pending.insert(msg.thread_id.clone(), 0);
            let title = notification_title_for(msg, lang);
            let summary_body = if lang.is_en() {
                format!("{n} new messages")
            } else {
                format!("{n} tin nhắn mới")
            };
            return Some(NotificationRequest {
                title,
                body: summary_body,
                thread_id: msg.thread_id.clone(),
                dbus_id: dbus_id(&msg.thread_id, "summary"),
                is_summary: true,
            });
        }
        None
    }
}

enum NotifJob {
    Message {
        req: NotificationRequest,
        lang: Lang,
        on_action: NotificationEventSink,
    },
    IncomingCall {
        lang: Lang,
        alert: IncomingCallAlert,
        on_action: NotificationEventSink,
    },
    CloseIncomingCall,
    DismissReadThreads {
        thread_ids: Vec<String>,
    },
}

/// Instance-owned notification state and bounded dispatch coordinator (zero global statics).
#[derive(Debug, Default)]
pub struct NotificationService {
    state: Mutex<FilterState>,
    last_sound_ms: AtomicI64,
    worker_tx: Mutex<Option<SyncSender<NotifJob>>>,
}

impl NotificationService {
    pub fn new() -> Self {
        Self::default()
    }

    fn enqueue_job(&self, job: NotifJob) {
        let Ok(mut guard) = self.worker_tx.lock() else {
            return;
        };
        if guard.is_none() {
            let (tx, rx) = mpsc::sync_channel::<NotifJob>(MAX_NOTIF_QUEUE);
            if std::thread::Builder::new()
                .name("zaly-notify".into())
                .spawn(move || run_notification_worker(rx))
                .is_ok()
            {
                *guard = Some(tx);
            }
        }
        if let Some(ref tx) = *guard {
            match tx.try_send(job) {
                Ok(()) | Err(mpsc::TrySendError::Full(_)) => {}
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    *guard = None;
                }
            }
        }
    }

    /// Evaluate incoming sound playback with active-chat suppression and 1.5s debounce.
    ///
    /// Suppresses sound when the app window is focused and the user is actively viewing
    /// that exact conversation, unless `cfg.sound_in_active_chat` is explicitly enabled.
    pub fn should_play_incoming_sound(
        &self,
        cfg: &ShellSettings,
        focused: bool,
        msg: &IncomingNotification,
        now_ms: i64,
    ) -> bool {
        if !cfg.sound || msg.mine || msg.muted {
            return false;
        }
        if focused && msg.is_active_chat && !cfg.sound_in_active_chat {
            return false;
        }
        let prev = self.last_sound_ms.load(Ordering::Relaxed);
        if prev > 0 && now_ms.saturating_sub(prev) < SOUND_DEBOUNCE_MS {
            return false;
        }
        self.last_sound_ms.store(now_ms, Ordering::Relaxed);
        true
    }

    /// Filter and dispatch an incoming message notification + debounced sound off-thread.
    pub fn notify_incoming(
        &self,
        cfg: &ShellSettings,
        focused: bool,
        msg: &IncomingNotification,
        sound: &SoundService,
        on_action: NotificationEventSink,
    ) {
        let now = now_ms();
        if self.should_play_incoming_sound(cfg, focused, msg, now) {
            sound.play_notification_sound(cfg);
        }
        let req = {
            let Ok(mut st) = self.state.lock() else {
                return;
            };
            st.decide(cfg, focused, msg, now)
        };
        let Some(req) = req else {
            return;
        };
        let lang = Lang::from_code(&cfg.lang);
        self.enqueue_job(NotifJob::Message {
            req,
            lang,
            on_action,
        });
    }

    /// Display a critical incoming call notification with Answer/Decline actions (on Linux).
    pub fn notify_incoming_call(
        &self,
        lang: Lang,
        alert: IncomingCallAlert,
        on_action: NotificationEventSink,
    ) {
        self.enqueue_job(NotifJob::IncomingCall {
            lang,
            alert,
            on_action,
        });
    }

    /// Dismiss the active incoming call notification banner.
    pub fn close_incoming_call_notification(&self) {
        self.enqueue_job(NotifJob::CloseIncomingCall);
    }

    /// Dismiss pending and delivered desktop notifications for read threads on the worker thread.
    pub fn dismiss_read_threads(&self, thread_ids: &[String]) {
        if thread_ids.is_empty() {
            return;
        }
        self.enqueue_job(NotifJob::DismissReadThreads {
            thread_ids: thread_ids.to_vec(),
        });
    }
}

fn run_notification_worker(rx: mpsc::Receiver<NotifJob>) {
    #[cfg(target_os = "linux")]
    let mut linux_notifier = linux::LinuxNotifier::new();

    while let Ok(job) = rx.recv() {
        match job {
            NotifJob::Message {
                req,
                lang,
                on_action,
            } => {
                #[cfg(target_os = "linux")]
                linux_notifier.show(&req, lang, on_action);
                #[cfg(target_os = "macos")]
                macos::show(&req, lang, on_action);
                #[cfg(target_os = "windows")]
                windows::show(&req, lang, on_action);
                #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
                let _ = (req, lang, on_action);
            }
            NotifJob::IncomingCall {
                lang,
                alert,
                on_action,
            } => {
                #[cfg(target_os = "linux")]
                linux_notifier.show_incoming_call(lang, alert, on_action);
                #[cfg(target_os = "macos")]
                macos::show_incoming_call(lang, alert, on_action);
                #[cfg(target_os = "windows")]
                windows::show_incoming_call(lang, alert, on_action);
                #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
                let _ = (lang, alert, on_action);
            }
            NotifJob::CloseIncomingCall => {
                #[cfg(target_os = "linux")]
                linux_notifier.close_incoming_call();
                #[cfg(target_os = "macos")]
                macos::close_incoming_call();
                #[cfg(target_os = "windows")]
                windows::close_incoming_call();
            }
            NotifJob::DismissReadThreads { thread_ids } => {
                #[cfg(target_os = "macos")]
                macos::dismiss_read_threads(&thread_ids);
                #[cfg(not(target_os = "macos"))]
                let _ = thread_ids;
            }
        }
    }
}

/// Escape Freedesktop notification body XML/HTML markup characters (`&`, `<`, `>`).
pub fn escape_freedesktop_markup(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) fn incoming_call_title(lang: Lang, alert: &IncomingCallAlert) -> String {
    let prefix = if alert.is_group {
        if alert.video {
            t(lang, "Cuộc gọi video nhóm đến", "Incoming group video call")
        } else {
            t(lang, "Cuộc gọi nhóm đến", "Incoming group call")
        }
    } else if alert.video {
        t(lang, "Cuộc gọi video đến", "Incoming video call")
    } else {
        t(lang, "Cuộc gọi thoại đến", "Incoming voice call")
    };
    format!("{prefix} · {}", alert.caller)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn body_or_fallback(body: &str, lang: Lang) -> String {
    if body.trim().is_empty() {
        t(lang, "(tin nhắn mới)", "(new message)").to_string()
    } else {
        body.to_string()
    }
}

fn is_raw_sender_id(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return true;
    }
    (trimmed.len() == 32
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
        || (trimmed.len() >= 8 && trimmed.bytes().all(|b| b.is_ascii_digit()))
}

/// Format localized notification title for `msg` (truncated to 80 chars).
pub fn notification_title_for(msg: &IncomingNotification, lang: Lang) -> String {
    let tname = msg.thread_name.trim();
    let sender = msg.sender.trim();
    let src: String = if msg.is_group {
        if !tname.is_empty() {
            format!("[{}] {}", t(lang, "Nhóm", "Group"), tname)
        } else {
            t(lang, "Tin nhắn nhóm mới", "New group message").to_string()
        }
    } else if !sender.is_empty() && !is_raw_sender_id(sender) {
        sender.to_string()
    } else if !tname.is_empty() {
        tname.to_string()
    } else {
        t(lang, "Tin nhắn mới", "New message").to_string()
    };
    src.chars().take(80).collect()
}

/// Format notification body preview (`"{Sender}: {text}"` for groups), truncated to 140 chars.
pub fn notification_body(msg: &IncomingNotification) -> String {
    let mapped = emoji_preview(&msg.text);
    let trimmed = mapped.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let full = if msg.is_group {
        let sender = msg.sender.trim();
        if !sender.is_empty() && !is_raw_sender_id(sender) {
            format!("{sender}: {trimmed}")
        } else {
            trimmed.to_string()
        }
    } else {
        trimmed.to_string()
    };
    let mut out: String = full.chars().take(140).collect();
    if full.chars().count() > 140 {
        out.push('…');
    }
    out
}

/// Stable non-zero FNV-1a D-Bus notification ID for `(thread_id, body)`.
pub fn dbus_id(thread_id: &str, body: &str) -> u32 {
    fn fnv(s: &str) -> u32 {
        let mut h: u32 = 0x811C_9DC5;
        for b in s.as_bytes() {
            h ^= *b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
        h
    }
    let id = fnv(thread_id) ^ fnv(body).rotate_left(7);
    if id == 0 { 1 } else { id }
}

/// Map known Zalo `[...]` smiley tokens to standard Unicode emoji while preserving unknown tokens.
pub fn emoji_preview(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let (before, tail) = rest.split_at(open);
        out.push_str(before);
        let Some(close) = tail[1..].find(']') else {
            out.push_str(tail);
            return collapse_whitespace(out);
        };
        let code = &tail[1..close + 1];
        match lookup_emoji(code) {
            Some(emoji) => out.push_str(emoji),
            None => out.push_str(&tail[..close + 2]),
        }
        rest = &tail[close + 2..];
    }
    out.push_str(rest);
    collapse_whitespace(out)
}

fn collapse_whitespace(s: String) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = false;
    for ch in s.chars() {
        let space = ch.is_whitespace();
        if space && last_space {
            continue;
        }
        last_space = space;
        if space {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

fn lookup_emoji(code: &str) -> Option<&'static str> {
    EMOJI_MAP.iter().find(|(c, _)| *c == code).map(|(_, e)| *e)
}

/// Zalo `[code]` -> Unicode emoji table.
pub const EMOJI_MAP: &[(&str, &str)] = &[
    ("smiley", "🙂"),
    ("cheeky", "😳"),
    ("pioneer", "😆"),
    ("laugh", "😄"),
    ("wink", "😉"),
    ("love", "😍"),
    ("kiss", "😘"),
    ("careless", "😌"),
    ("heart", "❤️"),
    ("broken", "💔"),
    ("anger", "😠"),
    ("sad", "😢"),
    ("sweat", "😓"),
    ("cry", "😭"),
    ("shy", "☺️"),
    ("sleepy", "😪"),
    ("shame", "😊"),
    ("tell", "🤭"),
    ("face", "😌"),
    ("gripe", "😑"),
    ("kms", "😂"),
    ("lol", "🤣"),
    ("hi", "👋"),
    ("notme", "🙅"),
    ("ok", "👌"),
    ("no", "👎"),
    ("yes", "👍"),
    ("thumbup", "👍"),
    ("heart_eyes", "😍"),
    ("clap", "👏"),
    ("rose", "🌹"),
    ("fire", "🔥"),
    ("star", "⭐"),
    ("cake", "🎂"),
    ("coffee", "☕"),
    ("beer", "🍺"),
    ("sbs", "🤐"),
    ("groggy", "😵"),
    ("think", "🤔"),
    ("boom", "💥"),
    ("batteries", "🔋"),
    ("silicon", "😬"),
    ("hug", "🤗"),
    ("muscle", "💪"),
    ("pray", "🙏"),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(thread: &str, sender: &str, text: &str) -> IncomingNotification {
        IncomingNotification {
            thread_id: thread.into(),
            thread_name: format!("Name {thread}"),
            sender: sender.into(),
            text: text.into(),
            is_group: false,
            mine: false,
            muted: false,
            is_active_chat: false,
        }
    }

    fn cfg() -> ShellSettings {
        ShellSettings::default()
    }

    #[test]
    fn group_notification_uses_group_name_as_title_and_prefixes_sender_in_body() {
        let mut st = FilterState::default();
        let gm = IncomingNotification {
            thread_id: "g1".into(),
            thread_name: "Nhóm Cư Dân Phú Đông".into(),
            sender: "Thái Trang".into(),
            text: "Chào mọi người".into(),
            is_group: true,
            mine: false,
            muted: false,
            is_active_chat: false,
        };
        let req = st
            .decide(&cfg(), false, &gm, 1_000_000)
            .expect("must emit group notification");
        assert_eq!(req.title, "[Nhóm] Nhóm Cư Dân Phú Đông");
        assert_eq!(req.body, "Thái Trang: Chào mọi người");

        let mut en_cfg = cfg();
        en_cfg.lang = "en".into();
        let req_en = st
            .decide(
                &en_cfg,
                false,
                &gm,
                1_000_000 + DEDUPE_WINDOW_MS + THREAD_COOLDOWN_MS,
            )
            .expect("must emit English group notification");
        assert_eq!(req_en.title, "[Group] Nhóm Cư Dân Phú Đông");
        assert_eq!(req_en.body, "Thái Trang: Chào mọi người");
    }

    #[test]
    fn group_notification_without_thread_name_never_falls_back_to_sender() {
        let mut st = FilterState::default();
        let gm = IncomingNotification {
            thread_id: "g2".into(),
            thread_name: String::new(),
            sender: "Thái Trang".into(),
            text: "Alo cả nhà".into(),
            is_group: true,
            mine: false,
            muted: false,
            is_active_chat: false,
        };
        let req = st
            .decide(&cfg(), false, &gm, 2_000_000)
            .expect("must emit group notification even without group name");
        assert_eq!(req.title, "Tin nhắn nhóm mới");
        assert_ne!(req.title, "Thái Trang");
        assert_eq!(req.body, "Thái Trang: Alo cả nhà");

        let mut en_cfg = cfg();
        en_cfg.lang = "en".into();
        let req_en = st
            .decide(
                &en_cfg,
                false,
                &gm,
                2_000_000 + DEDUPE_WINDOW_MS + THREAD_COOLDOWN_MS,
            )
            .expect("must emit English group notification");
        assert_eq!(req_en.title, "New group message");
        assert_eq!(req_en.body, "Thái Trang: Alo cả nhà");
    }

    #[test]
    fn skips_focused_own_muted_and_disabled() {
        let mut st = FilterState::default();
        let now = 1_000_000;
        assert!(
            st.decide(&cfg(), true, &msg("a", "Bob", "hi"), now)
                .is_none()
        );
        let mut m = msg("a", "Bob", "hi");
        m.mine = true;
        assert!(st.decide(&cfg(), false, &m, now).is_none());
        let mut m = msg("a", "Bob", "hi");
        m.muted = true;
        assert!(st.decide(&cfg(), false, &m, now).is_none());
        let mut c = cfg();
        c.notifications = false;
        assert!(st.decide(&c, false, &msg("a", "Bob", "hi"), now).is_none());
    }

    #[test]
    fn emits_correct_title_and_body() {
        let mut st = FilterState::default();
        let m = msg("t1", "An", "Em ơi, đi ăn [smiley] không?");
        let r = st.decide(&cfg(), false, &m, 1000).unwrap();
        assert_eq!(r.title, "An");
        assert_eq!(r.body, "Em ơi, đi ăn 🙂 không?");
        assert_eq!(r.thread_id, "t1");
        assert!(!r.is_summary);

        let m2 = msg("t2", "", "abc");
        let r2 = st.decide(&cfg(), false, &m2, 1000).unwrap();
        assert_eq!(r2.title, "Name t2");

        let m3 = msg("t3", "B", "[Sticker]");
        let r3 = st.decide(&cfg(), false, &m3, 1000).unwrap();
        assert_eq!(r3.body, "[Sticker]");
    }

    #[test]
    fn truncates_like_reference() {
        let long_body: String = "a".repeat(200);
        let mut st = FilterState::default();
        let r = st
            .decide(&cfg(), false, &msg("t", &"n".repeat(100), &long_body), 0)
            .unwrap();
        assert_eq!(r.title.chars().count(), 80);
        assert_eq!(r.body.chars().count(), 141);
        assert!(r.body.ends_with('…'));
    }

    #[test]
    fn dedupe_identical_within_window() {
        let mut st = FilterState::default();
        let m = msg("t", "A", "duplicate");
        assert!(st.decide(&cfg(), false, &m, 0).is_some());
        assert!(st.decide(&cfg(), false, &m, 1_000).is_none());
        assert!(
            st.decide(&cfg(), false, &m, DEDUPE_WINDOW_MS + THREAD_COOLDOWN_MS)
                .is_some()
        );
    }

    #[test]
    fn thread_cooldown_suppresses_fast_burst() {
        let mut st = FilterState::default();
        assert!(
            st.decide(&cfg(), false, &msg("t", "A", "msg 1"), 0)
                .is_some()
        );
        for i in 2..4u32 {
            let body = format!("msg {i}");
            assert!(
                st.decide(&cfg(), false, &msg("t", "A", &body), 1_000)
                    .is_none(),
                "msg {i} must be suppressed by 3s cooldown"
            );
        }
    }

    #[test]
    fn burst_collapses_into_summary() {
        let mut st = FilterState::default();
        assert!(st.decide(&cfg(), false, &msg("t", "A", "m0"), 0).is_some());
        for i in 1..BURST_LIMIT {
            let body = format!("m{i}");
            assert!(
                st.decide(&cfg(), false, &msg("t", "A", &body), 400 + 300 * i as i64)
                    .is_none()
            );
        }
        let r = st
            .decide(&cfg(), false, &msg("t", "A", "m5"), 1_700)
            .unwrap();
        assert!(r.is_summary);
        assert_eq!(r.body, "5 tin nhắn mới");

        for i in 6..11u32 {
            let body = format!("m{i}");
            assert!(
                st.decide(&cfg(), false, &msg("t", "A", &body), 1_800 + 20 * i as i64)
                    .is_none(),
                "m{i} must be suppressed by summary interval + cooldown"
            );
        }
        let r = st
            .decide(
                &cfg(),
                false,
                &msg("t", "A", "m12"),
                1_700 + THREAD_COOLDOWN_MS,
            )
            .expect("must fire normally after 3s cooldown");
        assert!(!r.is_summary);
    }

    #[test]
    fn distinct_threads_do_not_share_cooldown() {
        let mut st = FilterState::default();
        assert!(st.decide(&cfg(), false, &msg("a", "A", "x"), 0).is_some());
        assert!(st.decide(&cfg(), false, &msg("b", "B", "x"), 0).is_some());
    }

    #[test]
    fn emoji_preview_maps_known_keeps_unknown() {
        assert_eq!(emoji_preview("ok [smiley] [thumbup]"), "ok 🙂 👍");
        assert_eq!(
            emoji_preview("hello [khongco]world"),
            "hello [khongco]world"
        );
        assert_eq!(emoji_preview("[Sticker]"), "[Sticker]");
        assert_eq!(emoji_preview("[ unclosed bracket"), "[ unclosed bracket");
        assert_eq!(emoji_preview("a[b]  b[c]"), "a[b] b[c]");
    }

    #[test]
    fn dbus_id_stable_and_nonzero() {
        let a = dbus_id("thread", "body");
        let b = dbus_id("thread", "body");
        let c = dbus_id("other", "body");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(dbus_id("", ""), 0);
    }

    #[test]
    fn empty_body_falls_back_to_placeholder() {
        let mut st = FilterState::default();
        let mut m = msg("t", "A", "   ");
        m.text = String::new();
        let r = st.decide(&cfg(), false, &m, 0).unwrap();
        assert_eq!(r.body, "(tin nhắn mới)");
    }

    #[test]
    fn respects_notify_when_focused_and_hide_preview() {
        let mut st = FilterState::default();
        let mut c = cfg();
        c.notify_when_focused = true;
        c.notify_hide_preview = true;
        let r = st
            .decide(&c, true, &msg("t", "Lan", "OTP 123456"), 10_000)
            .expect("notify_when_focused=true must allow notification while focused");
        assert_eq!(r.title, "Lan");
        assert_eq!(r.body, "Bạn có tin nhắn mới");
    }

    #[test]
    fn localizes_english_notifications() {
        let mut st = FilterState::default();
        let mut c = cfg();
        c.lang = "en".into();
        c.notify_hide_preview = true;
        let r = st.decide(&c, false, &msg("t", "Lan", "Secret"), 0).unwrap();
        assert_eq!(r.body, "You have a new message");

        c.notify_hide_preview = false;
        let mut empty = msg("t2", "Bob", "");
        empty.text.clear();
        let r2 = st.decide(&c, false, &empty, 0).unwrap();
        assert_eq!(r2.body, "(new message)");

        for i in 1..BURST_LIMIT {
            let body = format!("m{i}");
            assert!(
                st.decide(&c, false, &msg("t2", "Bob", &body), 200 * i as i64)
                    .is_none()
            );
        }
        let r3 = st
            .decide(&c, false, &msg("t2", "Bob", "m5"), 1_200)
            .unwrap();
        assert!(r3.is_summary);
        assert_eq!(r3.body, "5 new messages");
    }

    #[test]
    fn incoming_sound_respects_active_chat_focus_and_debounce() {
        let svc = NotificationService::new();
        let mut c = cfg();
        c.sound = true;
        c.notify_when_focused = false;
        c.sound_in_active_chat = false;
        let m = msg("t1", "Lan", "hi");
        assert!(svc.should_play_incoming_sound(&c, false, &m, 10_000));
        assert!(!svc.should_play_incoming_sound(&c, false, &m, 10_800));
        assert!(svc.should_play_incoming_sound(&c, true, &m, 12_000));

        // Active chat while window focused is muted by default until user opts in.
        let mut active = m.clone();
        active.is_active_chat = true;
        assert!(!svc.should_play_incoming_sound(&c, true, &active, 16_000));
        assert!(svc.should_play_incoming_sound(&c, false, &active, 16_000));
        c.sound_in_active_chat = true;
        assert!(svc.should_play_incoming_sound(&c, true, &active, 18_000));

        let mut mine = m.clone();
        mine.mine = true;
        assert!(!svc.should_play_incoming_sound(&c, false, &mine, 20_000));
        let mut muted = m.clone();
        muted.muted = true;
        assert!(!svc.should_play_incoming_sound(&c, false, &muted, 20_000));
        c.sound = false;
        assert!(!svc.should_play_incoming_sound(&c, false, &m, 20_000));
    }

    #[test]
    fn filter_state_caps_seen_and_thread_maps_under_burst() {
        let mut st = FilterState::default();
        let c = cfg();
        for i in 0..2_000u32 {
            let m = msg(&format!("t-{i}"), "Sender", &format!("unique body {i}"));
            let _ = st.decide(&c, false, &m, 1_000);
        }
        assert!(st.seen.len() <= MAX_FILTER_SEEN);
        assert!(st.thread_last_fire.len() <= MAX_FILTER_THREADS);
    }

    #[test]
    fn freedesktop_markup_escapes_xml_tags_and_ampersands() {
        assert_eq!(
            escape_freedesktop_markup("Tom & Jerry <a href=\"https://evil\">click</a>"),
            "Tom &amp; Jerry &lt;a href=\"https://evil\"&gt;click&lt;/a&gt;"
        );
    }

    #[test]
    fn dismiss_read_threads_handles_empty_and_non_empty_slices() {
        let svc = NotificationService::new();
        svc.dismiss_read_threads(&[]);
        assert!(svc.worker_tx.lock().unwrap().is_none());
        svc.dismiss_read_threads(&["thread_a".into(), "thread_b".into()]);
        assert!(svc.worker_tx.lock().unwrap().is_some());
    }
}
