//! Host abstraction decoupling `zalo-rtc` from `AppCore`, `zalo-storage`, and UI layers.

use std::path::{Path, PathBuf};

use serde_json::Value;
use zalo_domain::config::ZaloCoreConfig;
use zalo_domain::events::DomainEvent;
use zalo_domain::i18n::Lang;
use zalo_domain::model::call::VideoEffectsConfig;
use zalo_protocol::context::{PC_API_TYPE, PC_API_VERSION};
use zalo_protocol::http;

/// Auth session snapshot so call tasks never hold any locks across `.await`.
#[derive(Clone, Debug)]
pub struct SessionSnapshot {
    pub uid: String,
    pub secret_key: String,
    pub imei: String,
    pub cookies: String,
    pub service_map: Value,
    pub zpw_ws: Vec<String>,
}

/// Optimistic group-call history entry persisted when a group call ends or is canceled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallHistoryMsg {
    pub thread_id: String,
    pub direction: String,
    pub sender: String,
    pub sender_uid: String,
    pub text: String,
    pub ts: i64,
    pub cli_msg_id: String,
    pub msg_type: String,
    pub content: String,
    pub conv_type: String,
}

/// Port implemented by the host runtime (`AppCore` / `ZaloEngine`) for `zalo-rtc`.
pub trait RtcHost: Send + Sync + 'static {
    fn data_dir(&self) -> &Path;
    fn session_snapshot(&self) -> Result<SessionSnapshot, String>;
    fn get_setting(&self, key: &str) -> Option<String>;
    fn set_setting(&self, key: &str, value: &str);
    fn emit_event(&self, event: DomainEvent);
    /// Persist a group call badge in local chat storage. Returns `true` if newly inserted.
    fn record_group_call_log(&self, msg: &CallHistoryMsg) -> bool;
    fn is_one_to_one_active(&self) -> bool;
    fn is_group_active(&self) -> bool;

    /// Persist a setting only if the active session UID still matches `expected_uid`.
    fn set_setting_for_uid(&self, expected_uid: &str, key: &str, value: &str) {
        if self
            .session_snapshot()
            .is_ok_and(|snap| snap.uid == expected_uid)
        {
            self.set_setting(key, value);
        }
    }

    fn core_config(&self) -> ZaloCoreConfig {
        ZaloCoreConfig::from_env()
    }

    fn lang(&self) -> Lang {
        Lang::Vi
    }

    fn noise_suppression_enabled(&self) -> bool {
        true
    }

    fn video_effects(&self) -> VideoEffectsConfig {
        VideoEffectsConfig::default()
    }

    fn selfie_seg_model_path(&self) -> PathBuf {
        self.data_dir()
            .join("models")
            .join("selfie_seg_v1")
            .join("model.onnx")
    }
}

/// Read cached 32-bit VoIP short UID (`short_uid`) from host settings.
pub fn cached_short_uid(host: &dyn RtcHost) -> Option<u32> {
    host.get_setting("short_uid")
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&v| v > 0 && v <= u32::MAX as u64)
        .map(|v| v as u32)
}

/// Persist the account's 32-bit VoIP short UID if non-zero and changed.
pub fn save_short_uid(host: &dyn RtcHost, uid: u32) {
    if uid == 0 || cached_short_uid(host) == Some(uid) {
        return;
    }
    host.set_setting("short_uid", &uid.to_string());
}

/// Persist the account's 32-bit VoIP short UID bound to `expected_uid` so stale async
/// tasks cannot write a prior account's `short_uid` across logout or account switch.
pub fn save_short_uid_for_uid(host: &dyn RtcHost, expected_uid: &str, uid: u32) {
    if uid == 0 || expected_uid.is_empty() || cached_short_uid(host) == Some(uid) {
        return;
    }
    host.set_setting_for_uid(expected_uid, "short_uid", &uid.to_string());
}

/// Resolve the current account's 32-bit VoIP short UID from cache or `/api/social/profile/me-v2`
/// (avoiding `our_short == 0`, which triggers error `-106` during ZRTC handshake).
pub async fn resolve_own_short_uid(host: &dyn RtcHost) -> u32 {
    if let Some(uid) = cached_short_uid(host) {
        return uid;
    }
    let Ok(snap) = host.session_snapshot() else {
        return 0;
    };
    let own_uid = snap.uid.clone();
    let mut ctx = zalo_protocol::context::create_pc_context(None);
    ctx.uid = Some(snap.uid);
    ctx.secret_key = Some(snap.secret_key.clone());
    ctx.imei = Some(snap.imei.clone());
    ctx.user_agent = Some(zalo_protocol::context::PC_USER_AGENT.into());
    ctx.api_type = PC_API_TYPE;
    ctx.api_version = PC_API_VERSION;

    let profile_host = http::resolve_host(&snap.service_map, &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());
    let Ok(v) = http::pc_get_with_cookies(
        &ctx,
        &snap.secret_key,
        &profile_host,
        "/api/social/profile/me-v2",
        &serde_json::json!({ "avatar_size": 120, "imei": snap.imei }),
        Some(&snap.cookies),
    )
    .await
    else {
        return 0;
    };
    if !host.session_snapshot().is_ok_and(|cur| cur.uid == own_uid) {
        return 0;
    }
    let uid = v
        .pointer("/data/profile/userId")
        .or_else(|| v.pointer("/profile/userId"))
        .and_then(|x| {
            x.as_u64()
                .or_else(|| x.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
        .filter(|&n| n > 0 && n <= u32::MAX as u64)
        .unwrap_or(0) as u32;
    if uid != 0 {
        save_short_uid_for_uid(host, &own_uid, uid);
    }
    uid
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;

    struct DummyHost {
        dir: PathBuf,
        settings: Mutex<HashMap<String, String>>,
    }

    impl RtcHost for DummyHost {
        fn data_dir(&self) -> &Path {
            &self.dir
        }
        fn session_snapshot(&self) -> Result<SessionSnapshot, String> {
            Err("no session".into())
        }
        fn get_setting(&self, key: &str) -> Option<String> {
            self.settings.lock().ok()?.get(key).cloned()
        }
        fn set_setting(&self, key: &str, value: &str) {
            if let Ok(mut g) = self.settings.lock() {
                g.insert(key.to_string(), value.to_string());
            }
        }
        fn emit_event(&self, _event: DomainEvent) {}
        fn record_group_call_log(&self, _msg: &CallHistoryMsg) -> bool {
            false
        }
        fn is_one_to_one_active(&self) -> bool {
            false
        }
        fn is_group_active(&self) -> bool {
            false
        }
    }

    #[test]
    fn short_uid_cache_roundtrip_and_bounds() {
        let host = DummyHost {
            dir: PathBuf::from("/tmp"),
            settings: Mutex::new(HashMap::new()),
        };
        assert_eq!(cached_short_uid(&host), None);
        save_short_uid(&host, 0);
        assert_eq!(cached_short_uid(&host), None);
        save_short_uid(&host, 466795960);
        assert_eq!(cached_short_uid(&host), Some(466795960));
        host.set_setting("short_uid", "1000000000000000002");
        assert_eq!(cached_short_uid(&host), None);

        // UID-bound save must refuse writes when no active session matches `expected_uid`.
        save_short_uid_for_uid(&host, "uid_a", 123456789);
        assert_eq!(cached_short_uid(&host), None);
    }
}
