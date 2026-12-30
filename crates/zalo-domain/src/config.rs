//! Centralized environment variable configuration for Zaly (`ZaloCoreConfig` and `ZalyAppConfig`).
//!
//! All runtime environment variable reads should go through this module rather than
//! scattering `std::env::var` across UI, storage, RTC, or engine code.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Core Zalo protocol, VoIP, and diagnostic configuration.
///
/// Preserves all existing `ZALO_*` and `ZCALL_*` variable names verbatim.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZaloCoreConfig {
    /// `ZALO_LAB_PROXY` — HTTP(S) proxy for QR / WebQR lab debugging.
    pub lab_proxy: Option<String>,
    /// `ZALO_TEST_IMEI` — IMEI override for live QR integration tests.
    pub test_imei: Option<String>,
    /// `ZALO_USER_DATA` — override for legacy call-engine user data directory.
    pub user_data_dir: Option<PathBuf>,
    /// `ZALO_SIDECAR_DEBUG` — verbose Zalo wire/sidecar debug logging.
    pub sidecar_debug: bool,
    /// `ZCALL_GROUP_SUBSCRIBE` — group SFU subscribe mode override.
    pub group_subscribe: Option<String>,
    /// `ZCALL_DEBUG_MEDIA` — verbose VoIP UDP relay/transport debug logging.
    pub debug_media: bool,
    /// `ZCALL_DUMP_SRTP` — VoIP SRTP packet dump debugging.
    pub dump_srtp: bool,
    /// `ZALY_FALLBACK_RELAYS` — comma-separated fallback VoIP relay addresses.
    pub fallback_relays: Vec<String>,
    /// `ZALY_CAMERA` — preferred camera device path/identifier override.
    pub preferred_camera: Option<String>,
}

/// Zaly desktop application, shell, media, and updater configuration (`ZALY_*`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZalyAppConfig {
    /// `ZALY_STDERR` — keep stderr/stdout attached to terminal instead of redirecting to `app.log`.
    pub stderr_log: bool,
    /// `ZALY_SELF_TEST` — run smoke self-test mode.
    pub self_test: bool,
    /// `ZALY_HEADLESS` — run in headless mode.
    pub headless: bool,
    /// `ZALY_API_CHECK` — run single headless live API check.
    pub api_check: bool,
    /// `ZALY_API_WATCH` — run periodic headless live API probe every `N` seconds.
    pub api_watch_secs: Option<u64>,
    /// `ZALY_NO_DESKTOP_INSTALL` — opt out of `~/.local/share` `.desktop`/icon installation.
    pub no_desktop_install: bool,
    /// `ZALY_SOUNDS_DIR` — custom sounds directory override.
    pub sounds_dir: Option<PathBuf>,
    /// `ZALY_UPDATE_MANIFEST_URL` — custom auto-updater manifest URL (`https://` or `localhost`).
    pub update_manifest_url: Option<String>,
    /// `ZALY_UPDATER_PUBKEY` — compile-time embedded Ed25519 public key (Base64).
    pub updater_pubkey_b64: Option<&'static str>,
    /// `ZALY_WS_DEBUG` — verbose WebSocket frame logging.
    pub ws_debug: bool,
    /// `ZALY_CALL_NOISE_SUPPRESSION` — PipeWire AEC & DSP noise suppression toggle.
    pub call_noise_suppression: bool,
    /// Explicit env override for `ZALY_CALL_NOISE_SUPPRESSION` (`None` when unset).
    pub call_noise_suppression_override: Option<bool>,
    /// `ZALY_LAVAPIPE` — Force Mesa Lavapipe software Vulkan ICD on Linux (`--lavapipe`).
    pub lavapipe: bool,
}

fn non_empty(val: Option<String>) -> Option<String> {
    val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn truthy_flag(val: Option<String>) -> bool {
    let Some(s) = non_empty(val) else {
        return false;
    };
    !matches!(
        s.to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

fn is_truthy_app_flag(val: Option<String>) -> bool {
    let Some(s) = non_empty(val) else {
        return false;
    };
    matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "yes")
}

impl ZaloCoreConfig {
    /// Read configuration from process environment variables.
    pub fn from_env() -> Self {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Construct configuration from a static key-value map (unit-testable without mutating env).
    pub fn from_map(map: &BTreeMap<String, String>) -> Self {
        Self::from_lookup(|k| map.get(k).cloned())
    }

    /// Construct configuration using a custom lookup function.
    pub fn from_lookup(mut get: impl FnMut(&str) -> Option<String>) -> Self {
        let fallback_relays = non_empty(get("ZALY_FALLBACK_RELAYS"))
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        Self {
            lab_proxy: non_empty(get("ZALO_LAB_PROXY")),
            test_imei: non_empty(get("ZALO_TEST_IMEI")),
            user_data_dir: non_empty(get("ZALO_USER_DATA")).map(PathBuf::from),
            sidecar_debug: truthy_flag(get("ZALO_SIDECAR_DEBUG")),
            group_subscribe: non_empty(get("ZCALL_GROUP_SUBSCRIBE")),
            debug_media: truthy_flag(get("ZCALL_DEBUG_MEDIA")),
            dump_srtp: truthy_flag(get("ZCALL_DUMP_SRTP")),
            fallback_relays,
            preferred_camera: non_empty(get("ZALY_CAMERA")),
        }
    }
}

impl ZalyAppConfig {
    /// Read configuration from process environment variables + compile-time `ZALY_UPDATER_PUBKEY`.
    pub fn from_env() -> Self {
        Self::from_lookup(
            |k| std::env::var(k).ok(),
            option_env!("ZALY_UPDATER_PUBKEY"),
        )
    }

    /// Construct configuration from a static key-value map (unit-testable without mutating env).
    pub fn from_map(
        map: &BTreeMap<String, String>,
        updater_pubkey_b64: Option<&'static str>,
    ) -> Self {
        Self::from_lookup(|k| map.get(k).cloned(), updater_pubkey_b64)
    }

    /// Construct configuration using a custom lookup function.
    pub fn from_lookup(
        mut get: impl FnMut(&str) -> Option<String>,
        updater_pubkey_b64: Option<&'static str>,
    ) -> Self {
        let api_watch_secs = non_empty(get("ZALY_API_WATCH")).and_then(|v| v.parse::<u64>().ok());
        let call_noise_suppression_raw = non_empty(get("ZALY_CALL_NOISE_SUPPRESSION"));
        let call_noise_suppression_override = call_noise_suppression_raw
            .as_ref()
            .map(|raw| is_truthy_app_flag(Some(raw.clone())));
        let call_noise_suppression = call_noise_suppression_override.unwrap_or(false);
        Self {
            stderr_log: is_truthy_app_flag(get("ZALY_STDERR")),
            self_test: is_truthy_app_flag(get("ZALY_SELF_TEST")),
            headless: is_truthy_app_flag(get("ZALY_HEADLESS")),
            api_check: is_truthy_app_flag(get("ZALY_API_CHECK")),
            api_watch_secs,
            no_desktop_install: non_empty(get("ZALY_NO_DESKTOP_INSTALL")).is_some(),
            sounds_dir: non_empty(get("ZALY_SOUNDS_DIR")).map(PathBuf::from),
            update_manifest_url: non_empty(get("ZALY_UPDATE_MANIFEST_URL")),
            updater_pubkey_b64: updater_pubkey_b64.filter(|s| !s.trim().is_empty()),
            ws_debug: is_truthy_app_flag(get("ZALY_WS_DEBUG")),
            call_noise_suppression,
            call_noise_suppression_override,
            lavapipe: is_truthy_app_flag(get("ZALY_LAVAPIPE")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_config_parses_exact_env_names() {
        let mut map = BTreeMap::new();
        map.insert("ZALO_LAB_PROXY".into(), "http://127.0.0.1:8080".into());
        map.insert("ZALO_TEST_IMEI".into(), "test-imei-123".into());
        map.insert("ZALO_USER_DATA".into(), "/tmp/zalo-user".into());
        map.insert("ZALO_SIDECAR_DEBUG".into(), "1".into());
        map.insert("ZCALL_GROUP_SUBSCRIBE".into(), "auto".into());
        map.insert("ZCALL_DEBUG_MEDIA".into(), "1".into());
        map.insert("ZCALL_DUMP_SRTP".into(), "1".into());
        map.insert(
            "ZALY_FALLBACK_RELAYS".into(),
            "1.2.3.4:443, 5.6.7.8:443 ,".into(),
        );
        map.insert("ZALY_CAMERA".into(), "/dev/video2".into());

        let cfg = ZaloCoreConfig::from_map(&map);
        assert_eq!(cfg.lab_proxy.as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(cfg.test_imei.as_deref(), Some("test-imei-123"));
        assert_eq!(cfg.user_data_dir, Some(PathBuf::from("/tmp/zalo-user")));
        assert!(cfg.sidecar_debug);
        assert_eq!(cfg.group_subscribe.as_deref(), Some("auto"));
        assert!(cfg.debug_media);
        assert!(cfg.dump_srtp);
        assert_eq!(
            cfg.fallback_relays,
            vec!["1.2.3.4:443".to_string(), "5.6.7.8:443".to_string()]
        );
        assert_eq!(cfg.preferred_camera.as_deref(), Some("/dev/video2"));
    }

    #[test]
    fn app_config_parses_zaly_env_vars_and_defaults() {
        let empty = BTreeMap::new();
        let def = ZalyAppConfig::from_map(&empty, None);
        assert!(!def.stderr_log);
        assert!(!def.self_test);
        assert!(!def.headless);
        assert!(!def.api_check);
        assert_eq!(def.api_watch_secs, None);
        assert!(!def.no_desktop_install);
        assert_eq!(def.sounds_dir, None);
        assert_eq!(def.update_manifest_url, None);
        assert_eq!(def.updater_pubkey_b64, None);
        assert!(!def.ws_debug);
        assert!(!def.call_noise_suppression);
        assert_eq!(def.call_noise_suppression_override, None);
        assert!(!def.lavapipe);

        let mut map = BTreeMap::new();
        map.insert("ZALY_STDERR".into(), "1".into());
        map.insert("ZALY_SELF_TEST".into(), "1".into());
        map.insert("ZALY_HEADLESS".into(), "1".into());
        map.insert("ZALY_API_CHECK".into(), "1".into());
        map.insert("ZALY_API_WATCH".into(), "60".into());
        map.insert("ZALY_NO_DESKTOP_INSTALL".into(), "1".into());
        map.insert("ZALY_SOUNDS_DIR".into(), "/tmp/sounds".into());
        map.insert(
            "ZALY_UPDATE_MANIFEST_URL".into(),
            "https://localhost:8443/latest.json".into(),
        );
        map.insert("ZALY_WS_DEBUG".into(), "1".into());
        map.insert("ZALY_CALL_NOISE_SUPPRESSION".into(), "true".into());
        map.insert("ZALY_LAVAPIPE".into(), "1".into());

        let cfg = ZalyAppConfig::from_map(&map, Some("base64pubkey=="));
        assert!(cfg.stderr_log);
        assert!(cfg.self_test);
        assert!(cfg.headless);
        assert!(cfg.api_check);
        assert_eq!(cfg.api_watch_secs, Some(60));
        assert!(cfg.no_desktop_install);
        assert_eq!(cfg.sounds_dir, Some(PathBuf::from("/tmp/sounds")));
        assert_eq!(
            cfg.update_manifest_url.as_deref(),
            Some("https://localhost:8443/latest.json")
        );
        assert_eq!(cfg.updater_pubkey_b64, Some("base64pubkey=="));
        assert!(cfg.ws_debug);
        assert!(cfg.call_noise_suppression);
        assert_eq!(cfg.call_noise_suppression_override, Some(true));
        assert!(cfg.lavapipe);
    }

    #[test]
    fn app_config_boolean_flags_accept_truthy_variants_case_insensitively() {
        for truthy in ["1", "true", "TRUE", "True", "yes", "YES", " Yes "] {
            let mut map = BTreeMap::new();
            map.insert("ZALY_STDERR".into(), truthy.into());
            map.insert("ZALY_SELF_TEST".into(), truthy.into());
            map.insert("ZALY_HEADLESS".into(), truthy.into());
            map.insert("ZALY_API_CHECK".into(), truthy.into());
            map.insert("ZALY_CALL_NOISE_SUPPRESSION".into(), truthy.into());
            let cfg = ZalyAppConfig::from_map(&map, None);
            assert!(cfg.stderr_log, "expected stderr_log true for {truthy:?}");
            assert!(cfg.self_test, "expected self_test true for {truthy:?}");
            assert!(cfg.headless, "expected headless true for {truthy:?}");
            assert!(cfg.api_check, "expected api_check true for {truthy:?}");
            assert!(
                cfg.call_noise_suppression,
                "expected call_noise_suppression true for {truthy:?}"
            );
        }

        for falsy in ["0", "false", "FALSE", "no", "off", "", "   ", "maybe", "2"] {
            let mut map = BTreeMap::new();
            map.insert("ZALY_STDERR".into(), falsy.into());
            map.insert("ZALY_SELF_TEST".into(), falsy.into());
            map.insert("ZALY_HEADLESS".into(), falsy.into());
            map.insert("ZALY_API_CHECK".into(), falsy.into());
            map.insert("ZALY_CALL_NOISE_SUPPRESSION".into(), falsy.into());
            let cfg = ZalyAppConfig::from_map(&map, None);
            assert!(!cfg.stderr_log, "expected stderr_log false for {falsy:?}");
            assert!(!cfg.self_test, "expected self_test false for {falsy:?}");
            assert!(!cfg.headless, "expected headless false for {falsy:?}");
            assert!(!cfg.api_check, "expected api_check false for {falsy:?}");
            assert!(
                !cfg.call_noise_suppression,
                "expected call_noise_suppression false for {falsy:?}"
            );
            let expected_override = if falsy.trim().is_empty() {
                None
            } else {
                Some(false)
            };
            assert_eq!(cfg.call_noise_suppression_override, expected_override);
        }
    }

    #[test]
    fn truthy_flag_rejects_empty_and_falsy_values() {
        assert!(!truthy_flag(None));
        for falsy in [
            "", "   ", "0", "false", "FALSE", "False", "no", "NO", "off", " OFF ",
        ] {
            assert!(
                !truthy_flag(Some(falsy.to_string())),
                "expected truthy_flag false for {falsy:?}"
            );
        }
        for truthy in ["1", "true", "TRUE", "yes", "on", "debug"] {
            assert!(
                truthy_flag(Some(truthy.to_string())),
                "expected truthy_flag true for {truthy:?}"
            );
        }
    }

    #[test]
    fn core_config_debug_flags_ignore_falsy_and_empty_values() {
        for falsy in ["", "   ", "0", "false", "FALSE", "no", "off"] {
            let mut map = BTreeMap::new();
            map.insert("ZALO_SIDECAR_DEBUG".into(), falsy.into());
            map.insert("ZCALL_DEBUG_MEDIA".into(), falsy.into());
            map.insert("ZCALL_DUMP_SRTP".into(), falsy.into());
            let cfg = ZaloCoreConfig::from_map(&map);
            assert!(
                !cfg.sidecar_debug,
                "sidecar_debug should be false for {falsy:?}"
            );
            assert!(
                !cfg.debug_media,
                "debug_media should be false for {falsy:?}"
            );
            assert!(!cfg.dump_srtp, "dump_srtp should be false for {falsy:?}");
        }

        for truthy in ["1", "true", "yes", "on"] {
            let mut map = BTreeMap::new();
            map.insert("ZALO_SIDECAR_DEBUG".into(), truthy.into());
            map.insert("ZCALL_DEBUG_MEDIA".into(), truthy.into());
            map.insert("ZCALL_DUMP_SRTP".into(), truthy.into());
            let cfg = ZaloCoreConfig::from_map(&map);
            assert!(
                cfg.sidecar_debug,
                "sidecar_debug should be true for {truthy:?}"
            );
            assert!(cfg.debug_media, "debug_media should be true for {truthy:?}");
            assert!(cfg.dump_srtp, "dump_srtp should be true for {truthy:?}");
        }
    }
}
