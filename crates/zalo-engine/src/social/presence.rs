//! Instance-owned user identity & presence caches plus online-status formatting.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use zalo_domain::model::social::UserMini;

pub(crate) const PRESENCE_CACHE_TTL_MS: i64 = 90_000;
pub(crate) const LAST_ONLINE_CACHE_CAP: usize = 512;

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Format epoch milliseconds as `DD/MM/YYYY` in UTC+7 (Vietnam standard time) using Howard Hinnant's algorithm.
fn format_date_ddmmyyyy(ts_ms: i64) -> String {
    let secs = ts_ms.div_euclid(1000) + 7 * 3600;
    let z = secs.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    format!("{d:02}/{m:02}/{y:04}")
}

pub fn format_last_online(last_raw: i64, en: bool) -> Option<String> {
    if last_raw <= 0 {
        return None;
    }
    let last_ms = if last_raw < 10_000_000_000 {
        last_raw * 1000
    } else {
        last_raw
    };
    let now = now_ms();
    let diff_s = (now - last_ms).max(0) / 1000;
    if diff_s < 300 {
        Some("online".to_string())
    } else if diff_s < 3600 {
        let mins = (diff_s / 60).max(1);
        Some(if en {
            format!("Active {mins}m ago")
        } else {
            format!("Truy cập {mins} phút trước")
        })
    } else if diff_s < 86_400 {
        let hrs = diff_s / 3600;
        Some(if en {
            format!("Active {hrs}h ago")
        } else {
            format!("Truy cập {hrs} giờ trước")
        })
    } else {
        let days = diff_s / 86_400;
        if days == 1 {
            Some(if en {
                "Active yesterday".to_string()
            } else {
                "Truy cập hôm qua".to_string()
            })
        } else if days <= 7 {
            Some(if en {
                format!("Active {days}d ago")
            } else {
                format!("Truy cập {days} ngày trước")
            })
        } else {
            let date_part = format_date_ddmmyyyy(last_ms);
            Some(if en {
                format!("Last seen {date_part}")
            } else {
                format!("Truy cập {date_part}")
            })
        }
    }
}

pub(crate) fn clean_avatar_url(avatar: &str) -> String {
    let t = avatar.trim();
    if t.is_empty() || t.ends_with("/default") {
        String::new()
    } else {
        t.to_string()
    }
}

pub(crate) fn record_friend_presence_capped(
    map: &mut HashMap<String, (Option<String>, i64)>,
    uid: &str,
    status: Option<String>,
    now: i64,
) {
    if !map.contains_key(uid) && map.len() >= LAST_ONLINE_CACHE_CAP {
        map.retain(|_, (_, ts)| now.saturating_sub(*ts) <= PRESENCE_CACHE_TTL_MS);
        if map.len() >= LAST_ONLINE_CACHE_CAP {
            let mut by_age: Vec<(String, i64)> =
                map.iter().map(|(k, (_, ts))| (k.clone(), *ts)).collect();
            by_age.sort_by_key(|(_, ts)| *ts);
            let evict_n = (map.len() - LAST_ONLINE_CACHE_CAP + 1).max(map.len() / 4);
            for (k, _) in by_age.into_iter().take(evict_n) {
                map.remove(&k);
            }
        }
    }
    map.insert(uid.to_string(), (status, now));
}

/// Instance-owned cache for user mini-profiles and friend online presence.
#[derive(Debug, Default)]
pub struct PresenceCaches {
    pub(crate) user_mini: Mutex<HashMap<String, UserMini>>,
    pub(crate) last_online: Mutex<HashMap<String, (Option<String>, i64)>>,
}

impl PresenceCaches {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn seed_user_mini(&self, uid: &str, global: &str, name: &str, avatar: &str) {
        let av = clean_avatar_url(avatar);
        let nm = if crate::wire_mappers::group::looks_unresolved_uid_name(name, uid) {
            String::new()
        } else {
            name.trim().to_string()
        };
        if nm.is_empty() && av.is_empty() {
            return;
        }
        if let Ok(mut map) = self.user_mini.lock() {
            if map.len() >= 1024 {
                map.clear();
            }
            let uid_key = uid.trim();
            let global_key = global.trim();
            for key in [
                Some(uid_key).filter(|k| !k.is_empty() && *k != "0"),
                Some(global_key)
                    .filter(|k| *k != uid_key && crate::social::resolve::looks_like_global_id(k)),
            ]
            .into_iter()
            .flatten()
            {
                let entry = map.entry(key.to_string()).or_default();
                if !nm.is_empty() && entry.name != nm {
                    entry.name = nm.clone();
                }
                if !av.is_empty() {
                    entry.avatar = av.clone();
                }
            }
        }
    }

    pub fn cached_user_mini(&self, uid: &str) -> Option<UserMini> {
        let key = uid.trim();
        if key.is_empty() {
            return None;
        }
        self.user_mini.lock().ok()?.get(key).cloned()
    }

    pub(crate) fn lookup_user_mini(&self, uid: &str) -> Option<UserMini> {
        self.cached_user_mini(uid)
    }

    pub fn invalidate_user_mini(&self, uid: &str) {
        let key = uid.trim();
        if key.is_empty() {
            return;
        }
        if let Ok(mut map) = self.user_mini.lock() {
            map.remove(key);
        }
    }

    pub fn note_friend_presence(&self, uid: &str, status: Option<String>) {
        if uid.trim().is_empty() {
            return;
        }
        let now = now_ms();
        if let Ok(mut g) = self.last_online.lock() {
            record_friend_presence_capped(&mut g, uid, status, now);
        }
    }

    pub fn cached_friend_presence(&self, uid: &str) -> Option<Option<String>> {
        let now = now_ms();
        let g = self.last_online.lock().ok()?;
        let (status, ts) = g.get(uid)?;
        if now.saturating_sub(*ts) <= PRESENCE_CACHE_TTL_MS {
            Some(status.clone())
        } else {
            None
        }
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.user_mini.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.last_online.lock() {
            g.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_last_online_supports_en_and_vi() {
        let now = now_ms();
        assert_eq!(format_last_online(0, true), None);
        assert_eq!(
            format_last_online(now - 60_000, true).as_deref(),
            Some("online")
        );
        assert_eq!(
            format_last_online(now - 10 * 60_000, true).as_deref(),
            Some("Active 10m ago")
        );
        assert_eq!(
            format_last_online(now - 10 * 60_000, false).as_deref(),
            Some("Truy cập 10 phút trước")
        );
        assert_eq!(
            format_last_online(now - 2 * 3_600_000, true).as_deref(),
            Some("Active 2h ago")
        );
        assert_eq!(
            format_last_online(now - 26 * 3_600_000, true).as_deref(),
            Some("Active yesterday")
        );
        assert_eq!(
            format_last_online(now - 3 * 86_400_000, true).as_deref(),
            Some("Active 3d ago")
        );
        assert!(
            format_last_online(now - 20 * 86_400_000, true)
                .unwrap()
                .starts_with("Last seen ")
        );
    }
}
