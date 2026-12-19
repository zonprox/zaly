//! OS keyring management (`vn.muoi.zaly` / `master_key_v1`) and legacy entry cleanup.

#[cfg(not(test))]
use zalo_domain::paths::{APP_ID, LEGACY_KEYRING_USER, MASTER_KEY_ENTRY};

use super::{decode_hex, encode_hex, random_bytes};

#[cfg(not(test))]
static WARNED_VAULT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(not(test))]
static MASTER_KEY_CACHE: std::sync::OnceLock<std::sync::Mutex<Option<[u8; 32]>>> =
    std::sync::OnceLock::new();

#[cfg(not(test))]
fn cache_lock() -> &'static std::sync::Mutex<Option<[u8; 32]>> {
    MASTER_KEY_CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

#[cfg(not(test))]
fn zeroize_key_slot(slot: &mut Option<[u8; 32]>) {
    if let Some(ref mut arr) = *slot {
        super::zeroize_bytes(arr);
    }
    *slot = None;
}

/// Zeroize and clear the in-memory master key cache so subsequent vault operations
/// must re-authenticate against the OS Keyring (call on logout, `force_logout`, or App Lock).
pub fn clear_cached_master_key() {
    #[cfg(not(test))]
    {
        match cache_lock().lock() {
            Ok(mut g) => zeroize_key_slot(&mut g),
            Err(mut poisoned) => zeroize_key_slot(poisoned.get_mut()),
        }
    }
}

/// Clear any cached master key and re-read from the OS Keyring (e.g. on session restore or QR login).
pub fn refresh_master_key_from_keyring() -> Result<[u8; 32], String> {
    clear_cached_master_key();
    try_load_or_create_master_key()
}

#[cfg(not(test))]
fn warn_vault_once(err: &str) {
    if !WARNED_VAULT.swap(true, std::sync::atomic::Ordering::Relaxed) {
        eprintln!(
            "[vault] OS Keyring unavailable ({err}); failing closed for encrypted account storage. \
             Install/start gnome-keyring or KWallet (Linux) to unlock."
        );
    }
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

/// Read or initialize the 256-bit `master_key` in OS Keyring, returning a detailed `Result` on error.
pub fn try_load_or_create_master_key() -> Result<[u8; 32], String> {
    #[cfg(test)]
    {
        Err("OS Keyring is disabled in #[cfg(test)]".to_string())
    }

    #[cfg(not(test))]
    {
        if let Ok(g) = cache_lock().lock()
            && let Some(k) = *g
        {
            return Ok(k);
        }
        let entry = keyring::Entry::new(APP_ID, MASTER_KEY_ENTRY).map_err(|e| e.to_string())?;
        let key = load_or_create_master_key_with(
            || match entry.get_password() {
                Ok(hex) => Ok(Some(hex)),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(e.to_string()),
            },
            |hex_fresh| entry.set_password(hex_fresh).map_err(|e| e.to_string()),
        )?;
        if let Ok(mut g) = cache_lock().lock() {
            *g = Some(key);
        }
        Ok(key)
    }
}

/// Read or initialize the single 256-bit `master_key` in OS Keyring (cached in RAM for the process lifetime).
/// In `#[cfg(test)]`, never touch the real OS Keyring to avoid polluting the developer machine's keyring.
pub fn load_or_create_master_key() -> Option<[u8; 32]> {
    #[cfg(test)]
    {
        None
    }

    #[cfg(not(test))]
    {
        match try_load_or_create_master_key() {
            Ok(k) => Some(k),
            Err(e) => {
                warn_vault_once(&e);
                None
            }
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
}
