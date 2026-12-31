//! Native macOS desktop and incoming-call notifications via `UNUserNotificationCenter`
//! with click-to-open-conversation and Answer/Decline call actions.
//!
//! Automatically falls back to `notify-rust` when running unbundled (e.g., `cargo run`
//! outside a signed `.app` bundle, where `UNUserNotificationCenter.currentNotificationCenter`
//! throws an Objective-C exception).

#![allow(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::ptr;
use std::sync::{Mutex, Once, OnceLock};

use block2::{Block, RcBlock};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject};
use objc2::{ClassType as _, define_class, msg_send, sel};
use objc2_foundation::{NSError, NSString};
use zalo_domain::events::SystemEvent;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::paths::APP_ID;
use zalo_domain::ports::platform::NotificationRequest;

use super::{IncomingCallAlert, NotificationEventSink, incoming_call_title};

#[link(name = "UserNotifications", kind = "framework")]
unsafe extern "C" {}

const INCOMING_CALL_NOTIF_IDENTIFIER: &str = "zaly-incoming-call";
const CALL_CATEGORY_IDENTIFIER: &str = "ZALY_INCOMING_CALL";
const ACTION_ACCEPT_CALL: &str = "ZALY_ACCEPT_CALL";
const ACTION_DECLINE_CALL: &str = "ZALY_DECLINE_CALL";
const DEFAULT_ACTION_IDENTIFIER: &str = "com.apple.UNNotificationDefaultActionIdentifier";

/// `UNAuthorizationOptionBadge (1) | Sound (2) | Alert (4)`.
const AUTH_OPTIONS: usize = 1 | 2 | 4;
/// `UNNotificationPresentationOptionSound (2) | List (8) | Banner (16)`.
const PRESENT_OPTIONS: usize = 2 | 8 | 16;
/// `UNNotificationActionOptionForeground (4)`.
const ACTION_OPT_FOREGROUND: usize = 4;
/// `UNNotificationActionOptionDestructive (2)`.
const ACTION_OPT_DESTRUCTIVE: usize = 2;

const MAX_TRACKED_NOTIF_THREADS: usize = 256;
const MAX_TRACKED_IDS_PER_THREAD: usize = 32;

static ACTION_SINK: OnceLock<Mutex<Option<NotificationEventSink>>> = OnceLock::new();
static DELEGATE_INSTALLED: Once = Once::new();
static DELEGATE_HOLDER: OnceLock<usize> = OnceLock::new();
static TRACKED_NOTIFS: OnceLock<Mutex<TrackedNotifIds>> = OnceLock::new();

#[derive(Default)]
struct TrackedNotifIds {
    by_thread: HashMap<String, VecDeque<String>>,
    thread_order: VecDeque<String>,
}

impl TrackedNotifIds {
    fn record(&mut self, thread_id: &str, notif_id: &str) {
        let tid = thread_id.trim();
        let nid = notif_id.trim();
        if tid.is_empty() || nid.is_empty() {
            return;
        }
        if !self.by_thread.contains_key(tid) {
            while self.thread_order.len() >= MAX_TRACKED_NOTIF_THREADS {
                let Some(oldest) = self.thread_order.pop_front() else {
                    break;
                };
                self.by_thread.remove(&oldest);
            }
            self.thread_order.push_back(tid.to_string());
        }
        let ids = self.by_thread.entry(tid.to_string()).or_default();
        if !ids.iter().any(|existing| existing == nid) {
            while ids.len() >= MAX_TRACKED_IDS_PER_THREAD {
                ids.pop_front();
            }
            ids.push_back(nid.to_string());
        }
    }

    fn take_threads(&mut self, thread_ids: &[String]) -> Vec<String> {
        let mut drained = Vec::new();
        for tid in thread_ids {
            let trimmed = tid.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(ids) = self.by_thread.remove(trimmed) {
                drained.extend(ids);
            }
        }
        if !drained.is_empty() {
            self.thread_order
                .retain(|tid| self.by_thread.contains_key(tid));
        }
        drained
    }
}

fn tracked_notifs_slot() -> &'static Mutex<TrackedNotifIds> {
    TRACKED_NOTIFS.get_or_init(|| Mutex::new(TrackedNotifIds::default()))
}

fn track_notification_id(thread_id: &str, notif_id: &str) {
    if let Ok(mut guard) = tracked_notifs_slot().lock() {
        guard.record(thread_id, notif_id);
    }
}

fn take_notification_ids_for_threads(thread_ids: &[String]) -> Vec<String> {
    tracked_notifs_slot()
        .lock()
        .map(|mut guard| guard.take_threads(thread_ids))
        .unwrap_or_default()
}

fn sink_slot() -> &'static Mutex<Option<NotificationEventSink>> {
    ACTION_SINK.get_or_init(|| Mutex::new(None))
}

fn update_action_sink(sink: NotificationEventSink) {
    if let Ok(mut guard) = sink_slot().lock() {
        *guard = Some(sink);
    }
}

fn emit_system_event(ev: SystemEvent) {
    let sink = sink_slot().lock().ok().and_then(|g| g.clone());
    if let Some(cb) = sink {
        cb(ev);
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "ZalyUserNotificationDelegate"]
    struct ZalyUserNotificationDelegate;

    impl ZalyUserNotificationDelegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &AnyObject,
            _notification: &AnyObject,
            completion: &Block<dyn Fn(usize)>,
        ) {
            completion.call((PRESENT_OPTIONS,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &AnyObject,
            response: &AnyObject,
            completion: &Block<dyn Fn()>,
        ) {
            handle_notification_response(response);
            completion.call(());
        }
    }
);

fn nsstring_to_rust(ptr_obj: *mut AnyObject) -> String {
    if ptr_obj.is_null() {
        return String::new();
    }
    // SAFETY: `ptr_obj` is non-null inside the active autoreleasepool; verify its Objective-C
    // runtime class via `isKindOfClass:` before borrowing it as `&NSString`.
    unsafe {
        let is_string: Bool = msg_send![ptr_obj, isKindOfClass: NSString::class()];
        if !is_string.as_bool() {
            return String::new();
        }
        let s: &NSString = &*(ptr_obj as *const NSString);
        s.to_string()
    }
}

fn handle_notification_response(response: &AnyObject) {
    autoreleasepool(|_| {
        // SAFETY: `response` is a valid `UNNotificationResponse` passed by `UserNotifications`.
        unsafe {
            let action_id_ptr: *mut AnyObject = msg_send![response, actionIdentifier];
            let action_id = nsstring_to_rust(action_id_ptr);
            let notif: *mut AnyObject = msg_send![response, notification];
            if notif.is_null() {
                return;
            }
            let req: *mut AnyObject = msg_send![notif, request];
            if req.is_null() {
                return;
            }
            let content: *mut AnyObject = msg_send![req, content];
            if content.is_null() {
                return;
            }
            let user_info: *mut AnyObject = msg_send![content, userInfo];
            if user_info.is_null() {
                return;
            }

            let kind_key = NSString::from_str("kind");
            let kind_val: *mut AnyObject = msg_send![user_info, objectForKey: &*kind_key];
            let kind = nsstring_to_rust(kind_val);

            if kind == "call" {
                let grp_key = NSString::from_str("is_group");
                let grp_val: *mut AnyObject = msg_send![user_info, objectForKey: &*grp_key];
                let is_group = nsstring_to_rust(grp_val) == "1";
                match action_id.as_str() {
                    ACTION_ACCEPT_CALL => {
                        let ev = if is_group {
                            SystemEvent::GroupCallAccept
                        } else {
                            SystemEvent::CallAccept { no_cam: false }
                        };
                        emit_system_event(ev);
                    }
                    ACTION_DECLINE_CALL => {
                        let ev = if is_group {
                            SystemEvent::GroupCallDecline
                        } else {
                            SystemEvent::CallDecline
                        };
                        emit_system_event(ev);
                    }
                    _ => {
                        emit_system_event(SystemEvent::ShowMainWindow);
                    }
                }
                return;
            }

            if action_id == DEFAULT_ACTION_IDENTIFIER || action_id.is_empty() {
                let tid_key = NSString::from_str("thread_id");
                let tid_val: *mut AnyObject = msg_send![user_info, objectForKey: &*tid_key];
                let thread_id = nsstring_to_rust(tid_val);
                if !thread_id.is_empty() {
                    emit_system_event(SystemEvent::OpenThread {
                        thread_id,
                        activation_token: None,
                    });
                } else {
                    emit_system_event(SystemEvent::ShowMainWindow);
                }
            }
        }
    });
}

fn has_app_bundle_identifier() -> bool {
    autoreleasepool(|_| {
        let Some(bundle_cls) = AnyClass::get(c"NSBundle") else {
            return false;
        };
        // SAFETY: `NSBundle.mainBundle.bundleIdentifier` is safe to query in any macOS process.
        unsafe {
            let main: *mut AnyObject = msg_send![bundle_cls, mainBundle];
            if main.is_null() {
                return false;
            }
            let ident: *mut AnyObject = msg_send![main, bundleIdentifier];
            !ident.is_null() && !nsstring_to_rust(ident).trim().is_empty()
        }
    })
}

fn ensure_un_center(lang: Lang) -> Option<*mut AnyObject> {
    if !has_app_bundle_identifier() {
        return None;
    }
    let center_cls = AnyClass::get(c"UNUserNotificationCenter")?;
    // SAFETY: Verified non-empty `NSBundle.mainBundle.bundleIdentifier`, so
    // `currentNotificationCenter` is guaranteed not to throw an unbundled assertion exception.
    let center: *mut AnyObject = unsafe { msg_send![center_cls, currentNotificationCenter] };
    if center.is_null() {
        return None;
    }

    DELEGATE_INSTALLED.call_once(|| {
        // SAFETY: Allocate one immortal delegate instance and attach it to the shared notification
        // center, then request alert/sound/badge authorization and register call actions.
        unsafe {
            let delegate: Option<Retained<ZalyUserNotificationDelegate>> =
                msg_send![ZalyUserNotificationDelegate::class(), new];
            let Some(delegate) = delegate else {
                return;
            };
            let raw_delegate = Retained::into_raw(delegate);
            let _ = DELEGATE_HOLDER.set(raw_delegate as usize);
            let _: () = msg_send![center, setDelegate: raw_delegate];

            let auth_block = RcBlock::new(|_granted: Bool, _err: *mut NSError| {});
            let _: () = msg_send![
                center,
                requestAuthorizationWithOptions: AUTH_OPTIONS,
                completionHandler: &*auth_block
            ];
        }
    });

    register_call_category(center, lang);
    Some(center)
}

fn register_call_category(center: *mut AnyObject, lang: Lang) {
    let Some(action_cls) = AnyClass::get(c"UNNotificationAction") else {
        return;
    };
    let Some(cat_cls) = AnyClass::get(c"UNNotificationCategory") else {
        return;
    };
    let Some(arr_cls) = AnyClass::get(c"NSArray") else {
        return;
    };
    let Some(set_cls) = AnyClass::get(c"NSSet") else {
        return;
    };
    let accept_id = NSString::from_str(ACTION_ACCEPT_CALL);
    let accept_title = NSString::from_str(t(lang, "Nghe máy", "Answer"));
    let decline_id = NSString::from_str(ACTION_DECLINE_CALL);
    let decline_title = NSString::from_str(t(lang, "Từ chối", "Decline"));
    let cat_id = NSString::from_str(CALL_CATEGORY_IDENTIFIER);

    // SAFETY: Standard `UserNotifications` class factory methods returning autoreleased objects.
    unsafe {
        let accept_act: *mut AnyObject = msg_send![
            action_cls,
            actionWithIdentifier: &*accept_id,
            title: &*accept_title,
            options: ACTION_OPT_FOREGROUND
        ];
        let decline_act: *mut AnyObject = msg_send![
            action_cls,
            actionWithIdentifier: &*decline_id,
            title: &*decline_title,
            options: ACTION_OPT_DESTRUCTIVE
        ];
        if accept_act.is_null() || decline_act.is_null() {
            return;
        }
        let actions_ptrs = [accept_act, decline_act];
        let actions_arr: *mut AnyObject = msg_send![
            arr_cls,
            arrayWithObjects: actions_ptrs.as_ptr(),
            count: actions_ptrs.len()
        ];
        let empty_arr: *mut AnyObject = msg_send![arr_cls, array];
        if actions_arr.is_null() || empty_arr.is_null() {
            return;
        }
        let category: *mut AnyObject = msg_send![
            cat_cls,
            categoryWithIdentifier: &*cat_id,
            actions: actions_arr,
            intentIdentifiers: empty_arr,
            options: 0usize
        ];
        if !category.is_null() {
            let cat_set: *mut AnyObject = msg_send![set_cls, setWithObject: category];
            if !cat_set.is_null() {
                let _: () = msg_send![center, setNotificationCategories: cat_set];
            }
        }
    }
}

fn ensure_fallback_bundle_id() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let _ = notify_rust::set_application(APP_ID);
    });
}

struct UnRequest<'a> {
    identifier: &'a str,
    title: &'a str,
    body: &'a str,
    thread_id: &'a str,
    category: Option<&'a str>,
    user_info_pairs: &'a [(&'a str, &'a str)],
    time_sensitive: bool,
}

fn schedule_un_request(center: *mut AnyObject, req: UnRequest<'_>) {
    let Some(content_cls) = AnyClass::get(c"UNMutableNotificationContent") else {
        return;
    };
    let Some(req_cls) = AnyClass::get(c"UNNotificationRequest") else {
        return;
    };
    let Some(dict_cls) = AnyClass::get(c"NSDictionary") else {
        return;
    };
    let ns_id = NSString::from_str(req.identifier);
    let ns_title = NSString::from_str(req.title);
    let ns_body = NSString::from_str(req.body);

    // SAFETY: All `UNMutableNotificationContent`, `NSDictionary`, and `UNNotificationRequest`
    // objects are created and consumed inside the enclosing `autoreleasepool`.
    unsafe {
        let content: Option<Retained<AnyObject>> = msg_send![content_cls, new];
        let Some(content) = content else {
            return;
        };
        let _: () = msg_send![&*content, setTitle: &*ns_title];
        let _: () = msg_send![&*content, setBody: &*ns_body];
        if !req.thread_id.is_empty() {
            let ns_thread = NSString::from_str(req.thread_id);
            let _: () = msg_send![&*content, setThreadIdentifier: &*ns_thread];
        }
        if let Some(cat) = req.category {
            let ns_cat = NSString::from_str(cat);
            let _: () = msg_send![&*content, setCategoryIdentifier: &*ns_cat];
        }
        if req.time_sensitive {
            let responds: Bool =
                msg_send![&*content, respondsToSelector: sel!(setInterruptionLevel:)];
            if responds.as_bool() {
                // `UNNotificationInterruptionLevelTimeSensitive = 2` (macOS 12+).
                let _: () = msg_send![&*content, setInterruptionLevel: 2usize];
            }
        }
        if !req.user_info_pairs.is_empty() {
            let ns_keys: Vec<Retained<NSString>> = req
                .user_info_pairs
                .iter()
                .map(|(k, _)| NSString::from_str(k))
                .collect();
            let ns_vals: Vec<Retained<NSString>> = req
                .user_info_pairs
                .iter()
                .map(|(_, v)| NSString::from_str(v))
                .collect();
            let key_ptrs: Vec<*const AnyObject> = ns_keys
                .iter()
                .map(|k| (&**k as *const NSString).cast())
                .collect();
            let val_ptrs: Vec<*const AnyObject> = ns_vals
                .iter()
                .map(|v| (&**v as *const NSString).cast())
                .collect();
            let dict: *mut AnyObject = msg_send![
                dict_cls,
                dictionaryWithObjects: val_ptrs.as_ptr(),
                forKeys: key_ptrs.as_ptr(),
                count: key_ptrs.len()
            ];
            if !dict.is_null() {
                let _: () = msg_send![&*content, setUserInfo: dict];
            }
        }
        let trigger: *mut AnyObject = ptr::null_mut();
        let request: *mut AnyObject = msg_send![
            req_cls,
            requestWithIdentifier: &*ns_id,
            content: &*content,
            trigger: trigger
        ];
        if !request.is_null() {
            let done_block = RcBlock::new(|_err: *mut NSError| {});
            let _: () = msg_send![
                center,
                addNotificationRequest: request,
                withCompletionHandler: &*done_block
            ];
        }
    }
}

pub fn show(req: &NotificationRequest, lang: Lang, on_action: NotificationEventSink) {
    update_action_sink(on_action);
    autoreleasepool(|_| {
        if let Some(center) = ensure_un_center(lang) {
            let id = format!("zaly-msg-{}", req.dbus_id);
            track_notification_id(&req.thread_id, &id);
            schedule_un_request(
                center,
                UnRequest {
                    identifier: &id,
                    title: &req.title,
                    body: &req.body,
                    thread_id: &req.thread_id,
                    category: None,
                    user_info_pairs: &[("kind", "message"), ("thread_id", &req.thread_id)],
                    time_sensitive: false,
                },
            );
            return;
        }
        ensure_fallback_bundle_id();
        let _ = notify_rust::Notification::new()
            .appname("Zaly")
            .summary(&req.title)
            .body(&req.body)
            .show();
    });
}

pub fn show_incoming_call(lang: Lang, alert: IncomingCallAlert, on_action: NotificationEventSink) {
    update_action_sink(on_action);
    let title = incoming_call_title(lang, &alert);
    let body = t(
        lang,
        "Chọn Nghe máy hoặc Từ chối, hoặc bấm để mở cửa sổ cuộc gọi.",
        "Choose Answer or Decline, or click to open the call window.",
    );
    autoreleasepool(|_| {
        if let Some(center) = ensure_un_center(lang) {
            let is_grp = if alert.is_group { "1" } else { "0" };
            schedule_un_request(
                center,
                UnRequest {
                    identifier: INCOMING_CALL_NOTIF_IDENTIFIER,
                    title: &title,
                    body,
                    thread_id: "zaly-calls",
                    category: Some(CALL_CATEGORY_IDENTIFIER),
                    user_info_pairs: &[("kind", "call"), ("is_group", is_grp)],
                    time_sensitive: true,
                },
            );
            return;
        }
        ensure_fallback_bundle_id();
        let _ = notify_rust::Notification::new()
            .appname("Zaly")
            .summary(&title)
            .body(body)
            .show();
    });
}

pub fn close_incoming_call() {
    autoreleasepool(|_| {
        if !has_app_bundle_identifier() {
            return;
        }
        let Some(center_cls) = AnyClass::get(c"UNUserNotificationCenter") else {
            return;
        };
        let Some(arr_cls) = AnyClass::get(c"NSArray") else {
            return;
        };
        let ns_id = NSString::from_str(INCOMING_CALL_NOTIF_IDENTIFIER);
        // SAFETY: Removes any pending or delivered incoming-call notification with our fixed ID.
        unsafe {
            let center: *mut AnyObject = msg_send![center_cls, currentNotificationCenter];
            if center.is_null() {
                return;
            }
            let arr: *mut AnyObject = msg_send![arr_cls, arrayWithObject: &*ns_id];
            if !arr.is_null() {
                let _: () = msg_send![center, removeDeliveredNotificationsWithIdentifiers: arr];
                let _: () =
                    msg_send![center, removePendingNotificationRequestsWithIdentifiers: arr];
            }
        }
    });
}

pub fn dismiss_read_threads(thread_ids: &[String]) {
    if thread_ids.is_empty() {
        return;
    }
    let ids = take_notification_ids_for_threads(thread_ids);
    if ids.is_empty() {
        return;
    }
    autoreleasepool(|_| {
        if !has_app_bundle_identifier() {
            return;
        }
        let Some(center_cls) = AnyClass::get(c"UNUserNotificationCenter") else {
            return;
        };
        let Some(arr_cls) = AnyClass::get(c"NSArray") else {
            return;
        };
        let ns_ids: Vec<Retained<NSString>> = ids.iter().map(|s| NSString::from_str(s)).collect();
        let id_ptrs: Vec<*const AnyObject> = ns_ids
            .iter()
            .map(|s| (&**s as *const NSString).cast())
            .collect();
        // SAFETY: `id_ptrs` points to live `NSString` instances retained in `ns_ids` for the
        // duration of the `msg_send!` calls inside the active `autoreleasepool`.
        unsafe {
            let center: *mut AnyObject = msg_send![center_cls, currentNotificationCenter];
            if center.is_null() {
                return;
            }
            let arr: *mut AnyObject = msg_send![
                arr_cls,
                arrayWithObjects: id_ptrs.as_ptr(),
                count: id_ptrs.len()
            ];
            if !arr.is_null() {
                let _: () =
                    msg_send![center, removePendingNotificationRequestsWithIdentifiers: arr];
                let _: () = msg_send![center, removeDeliveredNotificationsWithIdentifiers: arr];
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracked_notifs_enforce_per_thread_and_thread_capacity_with_fifo_eviction() {
        let mut tracker = TrackedNotifIds::default();
        for i in 0..=MAX_TRACKED_IDS_PER_THREAD {
            tracker.record("t0", &format!("id-{i}"));
        }
        assert_eq!(
            tracker.by_thread.get("t0").unwrap().len(),
            MAX_TRACKED_IDS_PER_THREAD
        );
        assert_eq!(
            tracker.by_thread.get("t0").unwrap().front().unwrap(),
            "id-1"
        );

        for t in 1..=MAX_TRACKED_NOTIF_THREADS {
            tracker.record(&format!("t{t}"), &format!("msg-{t}"));
        }
        assert_eq!(tracker.by_thread.len(), MAX_TRACKED_NOTIF_THREADS);
        assert!(!tracker.by_thread.contains_key("t0"));

        let drained = tracker.take_threads(&["t1".into(), "t2".into()]);
        assert_eq!(drained, vec!["msg-1".to_string(), "msg-2".to_string()]);
        assert!(!tracker.by_thread.contains_key("t1"));
        assert!(!tracker.by_thread.contains_key("t2"));
        assert_eq!(tracker.thread_order.len(), MAX_TRACKED_NOTIF_THREADS - 2);
    }
}
