//! OS keyring management (`vn.muoi.zaly` / `master_key_v1` and per-account entries) and legacy cleanup.

use std::collections::HashMap;

use zalo_domain::paths::MASTER_KEY_ENTRY;
#[cfg(not(test))]
use zalo_domain::paths::{APP_ID, LEGACY_KEYRING_USER};

use super::{decode_hex, encode_hex, random_bytes};

static MASTER_KEY_CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, [u8; 32]>>> =
    std::sync::OnceLock::new();

fn cache_lock() -> &'static std::sync::Mutex<HashMap<String, [u8; 32]>> {
    MASTER_KEY_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn zeroize_cache_entries(map: &mut HashMap<String, [u8; 32]>, entry: Option<&str>) {
    match entry {
        Some(raw) => {
            let key_name = raw.trim();
            if !key_name.is_empty()
                && let Some(mut arr) = map.remove(key_name)
            {
                super::zeroize_bytes(&mut arr);
            }
        }
        None => {
            for (_, mut arr) in map.drain() {
                super::zeroize_bytes(&mut arr);
            }
        }
    }
}

/// Zeroize and clear the in-memory master key cache for a specific `entry` (when `Some`)
/// or all cached entries (when `None`), forcing subsequent vault operations to re-authenticate
/// against the OS Keyring (call on logout, `force_logout`, or App Lock).
pub fn clear_cached_master_key(entry: Option<&str>) {
    match cache_lock().lock() {
        Ok(mut g) => zeroize_cache_entries(&mut g, entry),
        Err(mut poisoned) => zeroize_cache_entries(poisoned.get_mut(), entry),
    }
}

/// Clear any cached master key for `MASTER_KEY_ENTRY` and re-read from the OS Keyring.
pub fn refresh_master_key_from_keyring() -> Result<[u8; 32], String> {
    refresh_master_key_from_keyring_for_entry(MASTER_KEY_ENTRY)
}

/// Clear any cached master key for `entry` and re-read from the OS Keyring.
pub fn refresh_master_key_from_keyring_for_entry(entry: &str) -> Result<[u8; 32], String> {
    clear_cached_master_key(Some(entry));
    try_load_or_create_master_key_for_entry(entry)
}

/// Core read/init logic for the 256-bit `master_key` that never silently overwrites an existing key:
/// - `read_entry` returns `Ok(Some(hex))`: decode 64-hex; if malformed -> return `Err(...)`,
///   **NEVER** call `write_entry` to overwrite the key stored in OS Keyring!
/// - `read_entry` returns `Ok(None)` (only on `keyring::Error::NoEntry`): generate a fresh 32B CSPRNG key and save it.
/// - `read_entry` returns `Err(e)` (locked keyring / D-Bus error / IO error): return `Err(e)`, do not overwrite.
pub fn load_or_create_master_key_with(
    read_entry: impl FnOnce() -> Result<Option<String>, String>,
    write_entry: impl FnOnce(&str) -> Result<(), String>,
) -> Result<[u8; 32], String> {
    match read_entry()? {
        Some(hex) => {
            let decoded = decode_hex(&hex).and_then(|mut v| {
                let arr = <[u8; 32]>::try_from(v.as_slice()).ok();
                super::zeroize_bytes(&mut v);
                arr
            });
            super::zeroize_string(hex);
            decoded.ok_or_else(|| {
                "corrupt master_key_v1 in OS Keyring (expected 64 hex chars) — refusing to overwrite existing key"
                    .to_string()
            })
        }
        None => {
            let fresh = random_bytes::<32>()?;
            let hex_fresh = encode_hex(&fresh);
            let res = write_entry(&hex_fresh);
            super::zeroize_string(hex_fresh);
            res?;
            Ok(fresh)
        }
    }
}

/// Entry-cached wrapper around [`load_or_create_master_key_with`].
pub(crate) fn load_or_create_cached_master_key_with(
    entry: &str,
    read_entry: impl FnOnce() -> Result<Option<String>, String>,
    write_entry: impl FnOnce(&str) -> Result<(), String>,
) -> Result<[u8; 32], String> {
    let key_name = entry.trim();
    if key_name.is_empty() {
        return Err("keyring entry name cannot be empty".to_string());
    }
    if let Ok(g) = cache_lock().lock()
        && let Some(k) = g.get(key_name)
    {
        return Ok(*k);
    }
    let key = load_or_create_master_key_with(read_entry, write_entry)?;
    if let Ok(mut g) = cache_lock().lock() {
        g.insert(key_name.to_string(), key);
    }
    Ok(key)
}

/// Read or initialize the 256-bit `master_key` for `MASTER_KEY_ENTRY` (`"master_key_v1"`).
pub fn try_load_or_create_master_key() -> Result<[u8; 32], String> {
    try_load_or_create_master_key_for_entry(MASTER_KEY_ENTRY)
}

/// Read or initialize the 256-bit `master_key` in OS Keyring for `entry`,
/// returning a detailed `Result` on error.
pub fn try_load_or_create_master_key_for_entry(entry: &str) -> Result<[u8; 32], String> {
    let key_name = entry.trim();
    if key_name.is_empty() {
        return Err("keyring entry name cannot be empty".to_string());
    }

    #[cfg(test)]
    {
        Err("OS Keyring is disabled in #[cfg(test)]".to_string())
    }

    #[cfg(not(test))]
    {
        let kr_entry = keyring::Entry::new(APP_ID, key_name).map_err(|e| {
            if matches!(e, keyring::Error::NoDefaultStore)
                && let Err(init_err) = keyring::Entry::store_status()
            {
                return format!("{e}: {init_err}");
            }
            e.to_string()
        })?;
        load_or_create_cached_master_key_with(
            key_name,
            || match kr_entry.get_password() {
                Ok(hex) => Ok(Some(hex)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(e.to_string()),
            },
            |hex_fresh| kr_entry.set_password(hex_fresh).map_err(|e| e.to_string()),
        )
    }
}

/// Zeroize the cached master key and remove `entry` from the OS Keyring (idempotent if absent).
pub fn delete_master_key_for_entry(entry: &str) -> Result<(), String> {
    let key_name = entry.trim();
    if key_name.is_empty() {
        return Err("keyring entry name cannot be empty".to_string());
    }
    clear_cached_master_key(Some(key_name));

    #[cfg(test)]
    {
        Err("OS Keyring is disabled in #[cfg(test)]".to_string())
    }

    #[cfg(not(test))]
    {
        let kr_entry = keyring::Entry::new(APP_ID, key_name).map_err(|e| e.to_string())?;
        match kr_entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Read the legacy keyring secret (`user = "session"`) for migration to `master_key_v1`.
pub fn load_legacy_keyring_secret() -> Option<String> {
    #[cfg(test)]
    {
        None
    }

    #[cfg(not(test))]
    {
        let entry = keyring::Entry::new(APP_ID, LEGACY_KEYRING_USER).ok()?;
        match entry.get_password() {
            Ok(s) if !s.is_empty() => Some(s),
            _ => None,
        }
    }
}

/// Remove the legacy keyring entry (`user = "session"`) after migration to envelope encryption.
pub fn clear_legacy_keyring_secret() {
    #[cfg(not(test))]
    {
        if let Ok(entry) = keyring::Entry::new(APP_ID, LEGACY_KEYRING_USER) {
            let _ = entry.delete_credential();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn master_key_corrupt_hex_or_keyring_error_never_overwrites_existing_entry() {
        // 1) Malformed hex -> return Err and NEVER call write_entry.
        let mut overwritten = false;
        let res_corrupt = load_or_create_master_key_with(
            || Ok(Some("not-valid-hex-zzzz".to_string())),
            |_| {
                overwritten = true;
                Ok(())
            },
        );
        assert!(res_corrupt.is_err(), "corrupt hex must fail closed");
        assert!(
            !overwritten,
            "must never overwrite existing keyring entry on corrupt hex"
        );

        // 2) Wrong hex length (16 bytes instead of 32 bytes) -> return Err and do not overwrite.
        let mut overwritten_short = false;
        let res_short = load_or_create_master_key_with(
            || Ok(Some("00112233445566778899aabbccddeeff".to_string())),
            |_| {
                overwritten_short = true;
                Ok(())
            },
        );
        assert!(res_short.is_err());
        assert!(!overwritten_short);

        // 3) Keyring locked / access error -> return Err and do not overwrite.
        let mut overwritten_locked = false;
        let res_locked = load_or_create_master_key_with(
            || Err("Secret Service collection is locked".to_string()),
            |_| {
                overwritten_locked = true;
                Ok(())
            },
        );
        assert!(res_locked.is_err());
        assert!(!overwritten_locked);

        // 4) Only on NoEntry (`Ok(None)`) generate a new 32B (64 hex) key and save to Keyring.
        let mut saved_hex = String::new();
        let created = load_or_create_master_key_with(
            || Ok(None),
            |hex| {
                saved_hex = hex.to_string();
                Ok(())
            },
        )
        .expect("NoEntry should create fresh 32B master key");
        assert_eq!(saved_hex.len(), 64);
        assert_eq!(encode_hex(&created), saved_hex);

        // 5) Re-reading the saved 64-hex key -> matches key and does not rewrite.
        let mut rewrote = false;
        let loaded = load_or_create_master_key_with(
            || Ok(Some(saved_hex.clone())),
            |_| {
                rewrote = true;
                Ok(())
            },
        )
        .expect("valid 64-hex should load");
        assert_eq!(loaded, created);
        assert!(!rewrote);
    }

    #[test]
    fn master_key_cache_isolates_entries_and_clears_selectively() {
        let entry_primary = "test_isolation_master_key_v1";
        let entry_acct2 = "test_isolation_master_key_v1_2002";
        clear_cached_master_key(Some(entry_primary));
        clear_cached_master_key(Some(entry_acct2));

        let hex_a = "11".repeat(32);
        let hex_b = "22".repeat(32);

        let mut reads_a = 0usize;
        let key_a1 = load_or_create_cached_master_key_with(
            entry_primary,
            || {
                reads_a += 1;
                Ok(Some(hex_a.clone()))
            },
            |_| Ok(()),
        )
        .expect("load entry A");
        let key_a2 = load_or_create_cached_master_key_with(
            entry_primary,
            || {
                reads_a += 1;
                Ok(Some(hex_a.clone()))
            },
            |_| Ok(()),
        )
        .expect("cached entry A");
        assert_eq!(reads_a, 1, "second read for same entry must hit cache");
        assert_eq!(key_a1, [0x11u8; 32]);
        assert_eq!(key_a1, key_a2);

        let mut reads_b = 0usize;
        let key_b1 = load_or_create_cached_master_key_with(
            entry_acct2,
            || {
                reads_b += 1;
                Ok(Some(hex_b.clone()))
            },
            |_| Ok(()),
        )
        .expect("load entry B");
        assert_eq!(reads_b, 1);
        assert_eq!(key_b1, [0x22u8; 32]);
        assert_ne!(key_a1, key_b1);

        // Clearing only entry_acct2 must leave entry_primary cached.
        clear_cached_master_key(Some(entry_acct2));
        let key_a3 = load_or_create_cached_master_key_with(
            entry_primary,
            || {
                reads_a += 1;
                Ok(Some("33".repeat(32)))
            },
            |_| Ok(()),
        )
        .expect("entry A must remain cached");
        assert_eq!(reads_a, 1);
        assert_eq!(key_a3, [0x11u8; 32]);

        let key_b2 = load_or_create_cached_master_key_with(
            entry_acct2,
            || {
                reads_b += 1;
                Ok(Some("44".repeat(32)))
            },
            |_| Ok(()),
        )
        .expect("entry B must re-read after selective clear");
        assert_eq!(reads_b, 2);
        assert_eq!(key_b2, [0x44u8; 32]);

        // Clearing None wipes all cached entries.
        clear_cached_master_key(None);
        let key_a4 = load_or_create_cached_master_key_with(
            entry_primary,
            || {
                reads_a += 1;
                Ok(Some("55".repeat(32)))
            },
            |_| Ok(()),
        )
        .expect("entry A must re-read after clear_cached_master_key(None)");
        assert_eq!(reads_a, 2);
        assert_eq!(key_a4, [0x55u8; 32]);

        // Empty entry names are rejected.
        assert!(try_load_or_create_master_key_for_entry("").is_err());
        assert!(delete_master_key_for_entry("   ").is_err());
        clear_cached_master_key(None);
    }
}
