//! Cross-platform secure keystore (Envelope Encryption — Linux / macOS / Windows).
//!
//! - Stores **only a single 32-byte `master_key` (64 hex chars)** in the OS Keyring
//!   (`GNOME Keyring`/`KWallet` on Linux, `Apple Keychain` on macOS,
//!   `Credential Manager` on Windows — safely under Windows' 2560B limit).
//! - From `master_key`, derives via `HKDF-SHA256` (`salt = b"zaly-vault-v1"`):
//!   - `session_key` (`info = "session-v1"`) to encrypt `{secret_key, cookies}` with **AES-256-GCM**
//!     (AAD = `uid`) directly inside `session.json`.
//!   - `db_key(uid)` (`info = "db-v1:<uid>"`) as the raw 256-bit key for **SQLCipher**
//!     (`accounts/<uid>/zaly.db`).
//! - Hashes hidden-conversation passcodes with **Argon2id** (backward-compatible verification & auto-upgrade from legacy MD5).
//! - Tightens directory (`0700`) / sensitive file & log (`0600`) permissions on Unix and deletes leftover legacy cookie files.

pub mod keyring;
pub mod permissions;

use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zalo_domain::error::{DomainError, DomainResult};
use zalo_domain::ports::vault::SecretVaultPort;

pub use keyring::{
    clear_cached_master_key, clear_legacy_keyring_secret, delete_master_key_for_entry,
    load_legacy_keyring_secret, load_or_create_master_key_with, refresh_master_key_from_keyring,
    refresh_master_key_from_keyring_for_entry, try_load_or_create_master_key,
    try_load_or_create_master_key_for_entry,
};
pub use permissions::{harden_data_dir, set_dir_mode_0700, set_file_mode_0600};

const HKDF_SALT: &[u8] = b"zaly-vault-v1";
pub const ENCRYPTED_BLOB_MAGIC: &[u8; 8] = b"ZALYENC1";
const LEGACY_ARGON2_PREFIX: &str = "argon2id$";
const PHC_ARGON2_PREFIX: &str = "$argon2id$";
const POLICY_ARGON2_VERSION: u32 = 19;
const POLICY_ARGON2_M_KIB: u32 = 19_456;
const POLICY_ARGON2_T_COST: u32 = 2;
const POLICY_ARGON2_P_COST: u32 = 1;
const MAX_ARGON2_M_KIB: u32 = 262_144;
const MAX_ARGON2_T_COST: u32 = 16;
const MAX_ARGON2_P_COST: u32 = 8;

#[inline]
pub(crate) fn zeroize_bytes(buf: &mut [u8]) {
    buf.fill(0);
    std::hint::black_box(buf);
}

#[inline]
pub(crate) fn zeroize_string(s: String) {
    let mut bytes = s.into_bytes();
    zeroize_bytes(&mut bytes);
}

#[derive(Debug, Serialize, Deserialize)]
struct SessionSecretsPayload {
    secret_key: String,
    cookies: String,
}

/// Zero-sized OS keyring & cryptographic vault adapter implementing [`SecretVaultPort`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Vault;

impl SecretVaultPort for Vault {
    fn try_load_or_create_master_key(&self) -> DomainResult<[u8; 32]> {
        try_load_or_create_master_key().map_err(DomainError::Vault)
    }

    fn derive_db_key_hex(&self, master_key: &[u8; 32], uid: &str) -> String {
        derive_db_key_hex(master_key, uid)
    }

    fn encrypt_session_secrets(
        &self,
        master_key: &[u8; 32],
        uid: &str,
        secret_key: &str,
        cookies: &str,
    ) -> DomainResult<String> {
        encrypt_session_secrets(master_key, uid, secret_key, cookies).map_err(DomainError::Vault)
    }

    fn decrypt_session_secrets(
        &self,
        master_key: &[u8; 32],
        uid: &str,
        encoded: &str,
    ) -> DomainResult<(String, String)> {
        decrypt_session_secrets(master_key, uid, encoded).map_err(DomainError::Vault)
    }

    fn hash_pin_argon2id(&self, pin: &str) -> DomainResult<(String, String)> {
        hash_pin_argon2id(pin).map_err(DomainError::Vault)
    }

    fn verify_pin_hash(&self, salt: &str, stored_hash: &str, pin: &str) -> (bool, bool) {
        verify_pin_hash(salt, stored_hash, pin)
    }

    fn harden_data_dir(&self, data_dir: &Path) {
        harden_data_dir(data_dir);
    }
}

pub fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| format!("CSPRNG error: {e}"))?;
    Ok(buf)
}

pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let s = hex.trim();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for pair in bytes.as_chunks::<2>().0 {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Derive a 256-bit key from `master_key` for context `info` using HKDF-SHA256.
pub fn derive_subkey(master: &[u8; 32], info: &[u8]) -> [u8; 32] {
    let hk = Hkdf::<Sha256>::new(Some(HKDF_SALT), master);
    let mut okm = [0u8; 32];
    // HKDF-SHA256 always accepts a 32-byte output length (<< 255 * 32).
    hk.expand(info, &mut okm)
        .expect("HKDF-SHA256 32-byte expand cannot fail");
    okm
}

/// Derive the raw 256-bit key as 64 hex chars for SQLCipher of account `uid`.
pub fn derive_db_key_hex(master: &[u8; 32], uid: &str) -> String {
    let info = format!("db-v1:{}", uid.trim());
    let sub = derive_subkey(master, info.as_bytes());
    encode_hex(&sub)
}

/// Retrieve the 64-hex SQLCipher key for account `uid` using `MASTER_KEY_ENTRY` (`"master_key_v1"`).
pub fn try_db_key_hex(uid: &str) -> Result<String, String> {
    try_db_key_hex_for_entry(uid, zalo_domain::paths::MASTER_KEY_ENTRY)
}

/// Retrieve the 64-hex SQLCipher key for account `uid` using an explicit OS Keyring `keyring_entry`.
pub fn try_db_key_hex_for_entry(uid: &str, keyring_entry: &str) -> Result<String, String> {
    let uid = uid.trim();
    if uid.is_empty() {
        return Err("empty account uid".to_string());
    }
    let entry = keyring_entry.trim();
    let effective_entry = if entry.is_empty() {
        zalo_domain::paths::MASTER_KEY_ENTRY
    } else {
        entry
    };
    let mut master = try_load_or_create_master_key_for_entry(effective_entry)?;
    let hex = derive_db_key_hex(&master, uid);
    zeroize_bytes(&mut master);
    Ok(hex)
}

/// Encrypt `{secret_key, cookies}` with AES-256-GCM (AAD = `uid`), returning a base64 string (`nonce || ct`).
pub fn encrypt_session_secrets(
    master: &[u8; 32],
    uid: &str,
    secret_key: &str,
    cookies: &str,
) -> Result<String, String> {
    let mut key_bytes = derive_subkey(master, b"session-v1");
    let cipher = Aes256Gcm::new_from_slice(&key_bytes);
    zeroize_bytes(&mut key_bytes);
    let cipher = cipher.map_err(|e| format!("AES-GCM initialization failed: {e}"))?;
    let nonce_bytes = random_bytes::<12>()?;
    let nonce = Nonce::from(nonce_bytes);
    let mut plain = serde_json::to_vec(&SessionSecretsPayload {
        secret_key: secret_key.to_string(),
        cookies: cookies.to_string(),
    })
    .map_err(|e| format!("session JSON serialization failed: {e}"))?;
    let ct_res = cipher.encrypt(
        &nonce,
        Payload {
            msg: &plain,
            aad: uid.trim().as_bytes(),
        },
    );
    zeroize_bytes(&mut plain);
    let ct = ct_res.map_err(|e| format!("session AES-GCM encryption failed: {e}"))?;
    let mut combined = Vec::with_capacity(12 + ct.len());
    combined.extend_from_slice(&nonce_bytes);
    combined.extend_from_slice(&ct);
    Ok(base64::engine::general_purpose::STANDARD.encode(combined))
}

/// Decrypt `encrypted_secrets` from `session.json`, returning `(secret_key, cookies)`.
pub fn decrypt_session_secrets(
    master: &[u8; 32],
    uid: &str,
    encoded: &str,
) -> Result<(String, String), String> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .map_err(|e| format!("session base64 decode failed: {e}"))?;
    if raw.len() <= 12 {
        return Err("encrypted session payload is too short".to_string());
    }
    let (nonce_bytes, ct) = raw.split_at(12);
    let mut key_bytes = derive_subkey(master, b"session-v1");
    let cipher = Aes256Gcm::new_from_slice(&key_bytes);
    zeroize_bytes(&mut key_bytes);
    let cipher = cipher.map_err(|e| format!("AES-GCM initialization failed: {e}"))?;
    let nonce_arr: [u8; 12] = nonce_bytes
        .try_into()
        .map_err(|_| "invalid encrypted session nonce length".to_string())?;
    let nonce = Nonce::from(nonce_arr);
    let mut plain = cipher
        .decrypt(
            &nonce,
            Payload {
                msg: ct,
                aad: uid.trim().as_bytes(),
            },
        )
        .map_err(|_| {
            "failed to decrypt session (Keyring key mismatch or tampered file)".to_string()
        })?;
    let parsed_res: Result<SessionSecretsPayload, _> = serde_json::from_slice(&plain);
    zeroize_bytes(&mut plain);
    let parsed = parsed_res.map_err(|e| format!("decrypted session JSON parse failed: {e}"))?;
    Ok((parsed.secret_key, parsed.cookies))
}

/// Returns `true` when `bytes` begins with the Zaly AES-256-GCM envelope header.
pub fn is_encrypted_blob(bytes: &[u8]) -> bool {
    bytes.len() > ENCRYPTED_BLOB_MAGIC.len() + 12 && bytes.starts_with(ENCRYPTED_BLOB_MAGIC)
}

fn validate_blob_domain<'a>(uid: &'a str, purpose: &'a str) -> Result<(&'a str, &'a str), String> {
    let clean_uid = uid.trim();
    let clean_purpose = purpose.trim();
    if clean_uid.is_empty() || clean_uid.contains(':') {
        return Err("encryption uid must be non-empty and cannot contain ':'".to_string());
    }
    if clean_purpose.is_empty() || clean_purpose.contains(':') {
        return Err("encryption purpose must be non-empty and cannot contain ':'".to_string());
    }
    Ok((clean_uid, clean_purpose))
}

/// Encrypt an arbitrary account-scoped binary blob (e.g. custom wallpaper) with HKDF-SHA256 + AES-256-GCM.
pub fn encrypt_account_blob(
    master: &[u8; 32],
    uid: &str,
    purpose: &str,
    plaintext: &[u8],
) -> Result<Vec<u8>, String> {
    let (clean_uid, clean_purpose) = validate_blob_domain(uid, purpose)?;
    let info = format!("{clean_purpose}-v1:{clean_uid}");
    let mut key_bytes = derive_subkey(master, info.as_bytes());
    let cipher = Aes256Gcm::new_from_slice(&key_bytes);
    zeroize_bytes(&mut key_bytes);
    let cipher = cipher.map_err(|e| format!("AES-GCM initialization failed: {e}"))?;
    let nonce_bytes = random_bytes::<12>()?;
    let nonce = Nonce::from(nonce_bytes);
    let aad = format!("{clean_uid}:{clean_purpose}");
    let ct = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|e| format!("blob AES-GCM encryption failed: {e}"))?;
    let mut out = Vec::with_capacity(ENCRYPTED_BLOB_MAGIC.len() + 12 + ct.len());
    out.extend_from_slice(ENCRYPTED_BLOB_MAGIC);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(out)
}

/// Decrypt an account-scoped blob created by [`encrypt_account_blob`].
pub fn decrypt_account_blob(
    master: &[u8; 32],
    uid: &str,
    purpose: &str,
    blob: &[u8],
) -> Result<Vec<u8>, String> {
    if !is_encrypted_blob(blob) {
        return Err("invalid encrypted blob header".to_string());
    }
    let (clean_uid, clean_purpose) = validate_blob_domain(uid, purpose)?;
    let info = format!("{clean_purpose}-v1:{clean_uid}");
    let mut key_bytes = derive_subkey(master, info.as_bytes());
    let cipher = Aes256Gcm::new_from_slice(&key_bytes);
    zeroize_bytes(&mut key_bytes);
    let cipher = cipher.map_err(|e| format!("AES-GCM initialization failed: {e}"))?;
    let header_len = ENCRYPTED_BLOB_MAGIC.len();
    let nonce_arr: [u8; 12] = blob[header_len..header_len + 12]
        .try_into()
        .map_err(|_| "invalid encrypted blob nonce".to_string())?;
    let nonce = Nonce::from(nonce_arr);
    let ct = &blob[header_len + 12..];
    let aad = format!("{clean_uid}:{clean_purpose}");
    cipher
        .decrypt(
            &nonce,
            Payload {
                msg: ct,
                aad: aad.as_bytes(),
            },
        )
        .map_err(|_| "failed to decrypt account blob (key mismatch or tampered data)".to_string())
}

fn argon2id_engine_with(
    m_kib: u32,
    t_cost: u32,
    p_cost: u32,
    out_len: usize,
) -> Option<Argon2<'static>> {
    let params = Params::new(m_kib, t_cost, p_cost, Some(out_len)).ok()?;
    Some(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

fn argon2id_engine() -> Argon2<'static> {
    // OWASP standard parameters: Argon2id v1.3, m = 19 MiB, t = 2, p = 1, output = 32 bytes.
    argon2id_engine_with(
        POLICY_ARGON2_M_KIB,
        POLICY_ARGON2_T_COST,
        POLICY_ARGON2_P_COST,
        32,
    )
    .expect("valid Argon2id params")
}

/// Hash the hidden-conversation passcode with Argon2id + 16-byte CSPRNG salt.
/// Returns `(salt_hex, "$argon2id$v=19$m=19456,t=2,p=1$<salt_b64>$<hash_b64>")`.
pub fn hash_pin_argon2id(pin: &str) -> Result<(String, String), String> {
    let salt_bytes = random_bytes::<16>()?;
    let salt_hex = encode_hex(&salt_bytes);
    let mut out = [0u8; 32];
    argon2id_engine()
        .hash_password_into(pin.trim().as_bytes(), &salt_bytes, &mut out)
        .map_err(|e| format!("Argon2id hashing failed: {e}"))?;
    let salt_b64 = base64::engine::general_purpose::STANDARD_NO_PAD.encode(salt_bytes);
    let hash_b64 = base64::engine::general_purpose::STANDARD_NO_PAD.encode(out);
    zeroize_bytes(&mut out);
    Ok((
        salt_hex,
        format!(
            "$argon2id$v={POLICY_ARGON2_VERSION}$m={POLICY_ARGON2_M_KIB},t={POLICY_ARGON2_T_COST},p={POLICY_ARGON2_P_COST}${salt_b64}${hash_b64}"
        ),
    ))
}

fn decode_b64_flexible(s: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(s)
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(s))
        .ok()
}

fn parse_phc_argon2id(stored: &str) -> Option<(u32, u32, u32, u32, Vec<u8>, Vec<u8>)> {
    // Format: $argon2id$v=19$m=19456,t=2,p=1$<salt_b64>$<hash_b64>
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 6 || !parts[0].is_empty() || parts[1] != "argon2id" {
        return None;
    }
    let ver_str = parts[2].strip_prefix("v=")?;
    let ver: u32 = ver_str.parse().ok()?;
    if ver != POLICY_ARGON2_VERSION {
        return None;
    }
    let mut m: Option<u32> = None;
    let mut t: Option<u32> = None;
    let mut p: Option<u32> = None;
    for kv in parts[3].split(',') {
        if let Some(val) = kv.strip_prefix("m=") {
            m = val.parse().ok();
        } else if let Some(val) = kv.strip_prefix("t=") {
            t = val.parse().ok();
        } else {
            let val = kv.strip_prefix("p=")?;
            p = val.parse().ok();
        }
    }
    let (m, t, p) = (m?, t?, p?);
    if !(1024..=MAX_ARGON2_M_KIB).contains(&m)
        || !(1..=MAX_ARGON2_T_COST).contains(&t)
        || !(1..=MAX_ARGON2_P_COST).contains(&p)
    {
        return None;
    }
    let salt_bytes = decode_b64_flexible(parts[4])?;
    let hash_bytes = decode_b64_flexible(parts[5])?;
    if salt_bytes.len() < 8 || !(16..=64).contains(&hash_bytes.len()) {
        return None;
    }
    Some((ver, m, t, p, salt_bytes, hash_bytes))
}

/// Verify the hidden-conversation or App Lock passcode against an Argon2id verifier.
/// Returns `(matched, needs_rehash)` — legacy MD5 verifiers are rejected (fail closed).
pub fn verify_pin_hash(salt: &str, stored_hash: &str, pin: &str) -> (bool, bool) {
    let pin = pin.trim();
    let stored = stored_hash.trim();
    if stored.starts_with(PHC_ARGON2_PREFIX) {
        let Some((ver, m, t, p, salt_bytes, expected)) = parse_phc_argon2id(stored) else {
            return (false, false);
        };
        let Some(engine) = argon2id_engine_with(m, t, p, expected.len()) else {
            return (false, false);
        };
        let mut out = vec![0u8; expected.len()];
        if engine
            .hash_password_into(pin.as_bytes(), &salt_bytes, &mut out)
            .is_err()
        {
            zeroize_bytes(&mut out);
            return (false, false);
        }
        let matched = ct_eq(&out, &expected);
        zeroize_bytes(&mut out);
        let below_policy = ver != POLICY_ARGON2_VERSION
            || m < POLICY_ARGON2_M_KIB
            || t < POLICY_ARGON2_T_COST
            || p < POLICY_ARGON2_P_COST;
        (matched, matched && below_policy)
    } else if let Some(expected_hex) = stored.strip_prefix(LEGACY_ARGON2_PREFIX) {
        let Some(salt_bytes) = decode_hex(salt) else {
            return (false, false);
        };
        let Some(expected) = decode_hex(expected_hex) else {
            return (false, false);
        };
        if expected.len() != 32 {
            return (false, false);
        }
        let mut out = [0u8; 32];
        if argon2id_engine()
            .hash_password_into(pin.as_bytes(), &salt_bytes, &mut out)
            .is_err()
        {
            zeroize_bytes(&mut out);
            return (false, false);
        }
        let matched = ct_eq(&out, &expected);
        zeroize_bytes(&mut out);
        // Upgrade legacy `argon2id$<hex>` records to full PHC format on next verification.
        (matched, matched)
    } else {
        // Legacy MD5 and unknown formats are rejected (fail closed).
        (false, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hkdf_derives_distinct_keys_per_uid_and_purpose() {
        let mk = [0x42u8; 32];
        let k_sess = encode_hex(&derive_subkey(&mk, b"session-v1"));
        let k_db1 = derive_db_key_hex(&mk, "1638179590741156401");
        let k_db2 = derive_db_key_hex(&mk, "636073905705159727");
        assert_eq!(k_db1.len(), 64);
        assert_eq!(k_db2.len(), 64);
        assert_ne!(k_sess, k_db1);
        assert_ne!(k_db1, k_db2);
        // Deterministic for the same master + uid.
        assert_eq!(k_db1, derive_db_key_hex(&mk, "1638179590741156401"));
    }

    #[test]
    fn session_secrets_aes_gcm_roundtrip_and_aad_tamper_rejected() {
        let mk = [0x99u8; 32];
        let uid = "1638179590741156401";
        let enc = encrypt_session_secrets(&mk, uid, "zpw-secret-xyz", "zpw_sek=abc; zpw_type=30")
            .expect("encrypt ok");
        assert!(!enc.contains("zpw-secret-xyz"));
        assert!(!enc.contains("zpw_sek"));
        let (sk, ck) = decrypt_session_secrets(&mk, uid, &enc).expect("decrypt ok");
        assert_eq!(sk, "zpw-secret-xyz");
        assert_eq!(ck, "zpw_sek=abc; zpw_type=30");
        // Changing uid (wrong AAD) -> must reject decryption.
        assert!(decrypt_session_secrets(&mk, "999999999", &enc).is_err());
        // Changing master key -> must reject decryption.
        assert!(decrypt_session_secrets(&[0x11u8; 32], uid, &enc).is_err());
    }

    #[test]
    fn pin_argon2id_phc_roundtrip_rehash_policy_and_md5_rejected() {
        let (salt, hash) = hash_pin_argon2id("2468").expect("argon2id ok");
        assert!(hash.starts_with(PHC_ARGON2_PREFIX));
        assert!(hash.contains("v=19$m=19456,t=2,p=1$"));
        assert_eq!(verify_pin_hash(&salt, &hash, "2468"), (true, false));
        assert_eq!(verify_pin_hash(&salt, &hash, "1234"), (false, false));

        // Low-cost PHC Argon2id verifier must verify AND signal rehash-on-verify.
        let low_salt = [0x22u8; 16];
        let mut low_out = [0u8; 32];
        argon2id_engine_with(4096, 1, 1, 32)
            .unwrap()
            .hash_password_into(b"5678", &low_salt, &mut low_out)
            .unwrap();
        let low_phc = format!(
            "$argon2id$v=19$m=4096,t=1,p=1${}${}",
            base64::engine::general_purpose::STANDARD_NO_PAD.encode(low_salt),
            base64::engine::general_purpose::STANDARD_NO_PAD.encode(low_out),
        );
        assert_eq!(verify_pin_hash("", &low_phc, "5678"), (true, true));
        assert_eq!(verify_pin_hash("", &low_phc, "0000"), (false, false));

        // Legacy `argon2id$<hex>` format still verifies and signals upgrade to PHC.
        let mut leg_out = [0u8; 32];
        argon2id_engine()
            .hash_password_into(b"1357", &low_salt, &mut leg_out)
            .unwrap();
        let leg_hex_salt = encode_hex(&low_salt);
        let leg_hash = format!("argon2id${}", encode_hex(&leg_out));
        assert_eq!(
            verify_pin_hash(&leg_hex_salt, &leg_hash, "1357"),
            (true, true)
        );

        // Legacy MD5 hashes MUST be rejected (fail closed).
        let old_salt = "deadbeef";
        // MD5("deadbeef9876")
        let old_hash = "912ec803b2ce49e4a541068d495ab570";
        assert_eq!(verify_pin_hash(old_salt, old_hash, "9876"), (false, false));
    }

    #[test]
    fn vault_port_trait_delegates_correctly() {
        let v = Vault;
        assert!(v.try_load_or_create_master_key().is_err());
        let mk = [0x33u8; 32];
        let dbk = v.derive_db_key_hex(&mk, "123");
        assert_eq!(dbk.len(), 64);
        let enc = v
            .encrypt_session_secrets(&mk, "123", "sk", "ck")
            .expect("encrypt");
        let (sk, ck) = v
            .decrypt_session_secrets(&mk, "123", &enc)
            .expect("decrypt");
        assert_eq!((sk, ck), ("sk".into(), "ck".into()));
        let (salt, hash) = v.hash_pin_argon2id("4321").expect("pin hash");
        assert_eq!(v.verify_pin_hash(&salt, &hash, "4321"), (true, false));
    }

    #[test]
    fn account_blob_aes_gcm_roundtrip_and_aad_isolation() {
        let mk = [0x5Au8; 32];
        let plain = b"\x89PNG\r\n\x1a\nwallpaper-payload";
        let blob = encrypt_account_blob(&mk, "1001", "wallpaper", plain).expect("encrypt blob");
        assert!(is_encrypted_blob(&blob));
        assert!(!is_encrypted_blob(plain));
        let dec = decrypt_account_blob(&mk, "1001", "wallpaper", &blob).expect("decrypt blob");
        assert_eq!(dec, plain);
        assert!(decrypt_account_blob(&mk, "2002", "wallpaper", &blob).is_err());
        assert!(decrypt_account_blob(&mk, "1001", "other", &blob).is_err());
        assert!(decrypt_account_blob(&[0x11u8; 32], "1001", "wallpaper", &blob).is_err());
        assert!(encrypt_account_blob(&mk, "", "wallpaper", plain).is_err());
        assert!(encrypt_account_blob(&mk, "1001", "", plain).is_err());
        assert!(encrypt_account_blob(&mk, "1001:evil", "wallpaper", plain).is_err());
        assert!(encrypt_account_blob(&mk, "1001", "wall:paper", plain).is_err());
        assert!(decrypt_account_blob(&mk, "", "wallpaper", &blob).is_err());
        assert!(decrypt_account_blob(&mk, "1001", "", &blob).is_err());
        assert!(decrypt_account_blob(&mk, "1001:evil", "wallpaper", &blob).is_err());
    }
}
