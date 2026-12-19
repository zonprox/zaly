//! Outgoing call debug configuration and centralized RTC environment access.
//!
//! File: `<data_dir>/call-debug.json`. `one_to_one` reloads it on every outgoing call,
//! so edits apply immediately without restarting.
//! `key_mode`:
//! - `auto` (default): response session for TX; RX prefers answer `srtpKey`,
//!   then answer `sessId` if different from ours, falling back to ours.
//! - `force_ours`: use only our session (ignore callee key).
//! - `force_peer_sess`: force answer `sessId` for both TX/RX.
//! - `force_answer_srtp`: force answer `srtpKey` (fail explicitly if absent in answer).
//! - `force_custom`: force `custom_key` (must be >= 30 chars).
//! - `try_all`: primary = answer key (if present), else peer sess, else ours;
//!   also injects `custom_key` into candidates so transport auto-locks.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zalo_domain::config::ZaloCoreConfig;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CallDebugConfig {
    pub key_mode: String,
    pub custom_key: String,
    pub verbose_answer: bool,
}

impl Default for CallDebugConfig {
    fn default() -> Self {
        Self {
            key_mode: "auto".into(),
            custom_key: String::new(),
            verbose_answer: false,
        }
    }
}

impl CallDebugConfig {
    pub fn normalized(&self) -> Self {
        let mode = match self.key_mode.as_str() {
            "auto" | "force_ours" | "force_peer_sess" | "force_answer_srtp" | "force_custom"
            | "try_all" => self.key_mode.clone(),
            _ => "auto".into(),
        };
        Self {
            key_mode: mode,
            custom_key: self.custom_key.trim().to_string(),
            verbose_answer: self.verbose_answer,
        }
    }
}

pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join("call-debug.json")
}

pub fn load(data_dir: &Path) -> CallDebugConfig {
    std::fs::read_to_string(path(data_dir))
        .ok()
        .and_then(|s| serde_json::from_str::<CallDebugConfig>(&s).ok())
        .map(|c| c.normalized())
        .unwrap_or_default()
}

pub fn save(data_dir: &Path, cfg: &CallDebugConfig) -> Result<(), String> {
    let cfg = cfg.normalized();
    let _ = std::fs::create_dir_all(data_dir);
    let s = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    std::fs::write(path(data_dir), s).map_err(|e| e.to_string())
}

/// Read the last `lines` lines of `call.log` for display in the debug panel.
pub fn tail_log(data_dir: &Path, lines: usize) -> String {
    let p = data_dir.join("call.log");
    let Ok(text) = std::fs::read_to_string(&p) else {
        return "(no call.log yet — place a call first)".into();
    };
    let all: Vec<&str> = text.lines().collect();
    let n = lines.clamp(5, 300);
    let start = all.len().saturating_sub(n);
    all[start..].join("\n")
}

/// Read fallback VoIP relay addresses from [`ZaloCoreConfig`] (`ZALY_FALLBACK_RELAYS`).
pub fn fallback_relays(cfg: &ZaloCoreConfig) -> &[String] {
    &cfg.fallback_relays
}

/// Read preferred camera override from [`ZaloCoreConfig`] (`ZALY_CAMERA`).
pub fn preferred_camera_override(cfg: &ZaloCoreConfig) -> Option<&str> {
    cfg.preferred_camera
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Read group SFU subscribe override from [`ZaloCoreConfig`] (`ZCALL_GROUP_SUBSCRIBE`).
pub fn group_subscribe_override(cfg: &ZaloCoreConfig) -> Option<String> {
    cfg.group_subscribe.clone()
}

/// Load [`ZaloCoreConfig`] from process environment variables.
pub fn core_config() -> ZaloCoreConfig {
    ZaloCoreConfig::from_env()
}

const MAX_RTC_LOG_BYTES: u64 = 5 * 1024 * 1024;
const MAX_RTC_LOG_CHARS: usize = 4096;

fn is_valid_relay_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let non_doc = cfg!(test) || !ip.is_documentation();
    non_doc
        && !ip.is_loopback()
        && !ip.is_private()
        && !ip.is_link_local()
        && !ip.is_multicast()
        && !ip.is_broadcast()
        && !ip.is_unspecified()
        && octets[0] != 0
        && octets[0] < 240
        && !(octets[0] == 100 && (octets[1] & 0xc0) == 64)
}

/// Validate that `addr` is a globally routable unicast relay/RTCP endpoint with a non-zero port.
pub(crate) fn is_valid_relay_addr(addr: &SocketAddr) -> bool {
    if addr.port() == 0 {
        return false;
    }
    match addr.ip() {
        IpAddr::V4(v4) => is_valid_relay_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_valid_relay_ipv4(v4);
            }
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && !v6.is_unicast_link_local()
                && !v6.is_unique_local()
        }
    }
}

fn is_valid_p2p_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_multicast()
        && !ip.is_broadcast()
        && !ip.is_unspecified()
        && octets[0] != 0
        && octets[0] < 240
}

/// Validate that `addr` is an acceptable P2P candidate (permits RFC1918 LAN; rejects loopback,
/// unspecified, link-local/metadata, multicast, broadcast, reserved, and port 0).
pub(crate) fn is_valid_p2p_addr(addr: &SocketAddr) -> bool {
    if addr.port() == 0 {
        return false;
    }
    match addr.ip() {
        IpAddr::V4(v4) => is_valid_p2p_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_valid_p2p_ipv4(v4);
            }
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && !v6.is_unicast_link_local()
        }
    }
}

/// Strip C0/C1 control characters (including `\r`, `\n`, `\x1b`) and bound length for safe logging.
pub(crate) fn sanitize_log_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_RTC_LOG_CHARS));
    for (count, ch) in s.chars().enumerate() {
        if count >= MAX_RTC_LOG_CHARS {
            out.push_str("...");
            break;
        }
        if ch.is_control() {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Append a single sanitized log line to `dir/filename`, rotating at 5 MiB.
pub(crate) fn append_rotated_log(dir: &Path, filename: &str, line: &str) {
    use std::io::Write;
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join(filename);
    if let Ok(md) = std::fs::metadata(&path)
        && md.len() > MAX_RTC_LOG_BYTES
    {
        let _ = std::fs::rename(&path, dir.join(format!("{filename}.1")));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn call_debug_config_normalizes_unknown_mode_and_trims_key() {
        let cfg = CallDebugConfig {
            key_mode: "bogus".into(),
            custom_key: "  secret-key-value  ".into(),
            verbose_answer: false,
        }
        .normalized();
        assert_eq!(cfg.key_mode, "auto");
        assert_eq!(cfg.custom_key, "secret-key-value");
        assert!(!cfg.verbose_answer);
    }

    #[test]
    fn core_config_overrides_work_via_domain_config() {
        let mut map = BTreeMap::new();
        map.insert("ZCALL_GROUP_SUBSCRIBE".into(), "full".into());
        map.insert(
            "ZALY_FALLBACK_RELAYS".into(),
            "203.0.113.1:4200, 198.51.100.2:4200".into(),
        );
        map.insert("ZALY_CAMERA".into(), "/dev/video4".into());
        let cfg = ZaloCoreConfig::from_map(&map);
        assert_eq!(group_subscribe_override(&cfg).as_deref(), Some("full"));
        assert_eq!(
            fallback_relays(&cfg),
            &[
                "203.0.113.1:4200".to_string(),
                "198.51.100.2:4200".to_string()
            ]
        );
        assert_eq!(preferred_camera_override(&cfg), Some("/dev/video4"));
    }
}
