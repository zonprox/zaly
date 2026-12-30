//! Instance-owned image memoization, negative-backoff cache, and singleflight request coalescing.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Maximum number of entries kept in the in-memory image URI memo cache.
pub(crate) const IMAGE_CACHE_MAX_ENTRIES: usize = 512;

/// Negative-cache TTL for failed image downloads: 10 min base, doubling backoff, capped at 60 min.
pub(crate) const IMG_FAIL_BASE_SECS: u64 = 600;
pub(crate) const IMG_FAIL_MAX_SECS: u64 = 3_600;

#[derive(Clone, Debug)]
pub(crate) struct ImageMemoEntry {
    pub(crate) uri: Option<String>,
    pub(crate) failures: u32,
    pub(crate) at: Instant,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ImgHit {
    Ready(Option<String>),
    Miss,
}

pub(crate) fn img_fail_ttl(failures: u32) -> u64 {
    let shift = failures.saturating_sub(1).min(3);
    (IMG_FAIL_BASE_SECS << shift).min(IMG_FAIL_MAX_SECS)
}

pub(crate) fn img_hit(map: &HashMap<String, ImageMemoEntry>, url: &str, now: Instant) -> ImgHit {
    let Some(entry) = map.get(url) else {
        return ImgHit::Miss;
    };
    match entry.uri {
        Some(_) => ImgHit::Ready(entry.uri.clone()),
        None => {
            let ttl = img_fail_ttl(entry.failures);
            if now.duration_since(entry.at).as_secs() < ttl {
                ImgHit::Ready(None)
            } else {
                ImgHit::Miss
            }
        }
    }
}

pub(crate) fn img_record(
    map: &mut HashMap<String, ImageMemoEntry>,
    url: &str,
    result: Option<String>,
    now: Instant,
) {
    if !map.contains_key(url) && map.len() >= IMAGE_CACHE_MAX_ENTRIES {
        let mut by_age: Vec<(String, Instant)> =
            map.iter().map(|(k, v)| (k.clone(), v.at)).collect();
        by_age.sort_by_key(|(_, at)| *at);
        let evict_count = (map.len() / 2).max(1);
        for (k, _) in by_age.into_iter().take(evict_count) {
            map.remove(&k);
        }
    }
    let failures = if result.is_some() {
        0
    } else {
        map.get(url).map(|e| e.failures + 1).unwrap_or(1)
    };
    map.insert(
        url.to_string(),
        ImageMemoEntry {
            uri: result,
            failures,
            at: now,
        },
    );
}

/// Strictly separate image size buckets so bubble previews never overwrite crisp Lightbox originals.
pub fn img_bucket(width: u32) -> &'static str {
    if width == 0 {
        "orig"
    } else if width <= 560 {
        "s"
    } else if width <= 1080 {
        "m"
    } else {
        "l"
    }
}

/// In-memory image cache key preserving sticker `eid` and other resource params while stripping ephemeral tokens.
pub fn img_cache_key(url: &str, width: u32) -> String {
    let mut parts = url.splitn(2, '?');
    let base = parts.next().unwrap_or(url);
    let kept = match parts.next() {
        Some(q) if !q.is_empty() => {
            let mut pairs: Vec<&str> = q
                .split('&')
                .filter(|pair| !pair.is_empty())
                .filter(|pair| {
                    let k = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
                    !matches!(
                        k.as_str(),
                        "key"
                            | "time"
                            | "t"
                            | "ts"
                            | "expires"
                            | "expire"
                            | "sig"
                            | "signature"
                            | "token"
                            | "_"
                    )
                })
                .collect();
            pairs.sort_unstable();
            pairs.join("&")
        }
        _ => String::new(),
    };
    if kept.is_empty() {
        format!("{base}#{}", img_bucket(width))
    } else {
        format!("{base}?{kept}#{}", img_bucket(width))
    }
}

pub(crate) struct ImgLockLease {
    locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    key: String,
    pub(crate) lock: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for ImgLockLease {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.locks.lock()
            && let Some(existing) = guard.get(&self.key)
            && Arc::ptr_eq(existing, &self.lock)
            && Arc::strong_count(existing) <= 2
        {
            guard.remove(&self.key);
        }
    }
}

/// Instance-owned image memo + singleflight lock registry.
#[derive(Debug, Default)]
pub struct ImageFetchCache {
    pub(crate) entries: Mutex<HashMap<String, ImageMemoEntry>>,
    pub(crate) locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
}

impl ImageFetchCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn acquire_lock(&self, key: &str) -> ImgLockLease {
        let mut guard = self.locks.lock().expect("img lock map");
        let lock = guard
            .entry(key.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        ImgLockLease {
            locks: Arc::clone(&self.locks),
            key: key.to_string(),
            lock,
        }
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.entries.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.locks.lock() {
            g.clear();
        }
    }
}
