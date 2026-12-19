//! Keyring, envelope encryption, and passcode vault port traits.

use std::path::Path;

use crate::error::DomainResult;

/// Cryptographic vault & filesystem permission port implemented by `zalo-storage`.
pub trait SecretVaultPort: Send + Sync {
    /// Load or create the 256-bit master key in the OS keyring.
    fn try_load_or_create_master_key(&self) -> DomainResult<[u8; 32]>;

    /// Derive the 64-character hex SQLCipher key for account `uid`.
    fn derive_db_key_hex(&self, master_key: &[u8; 32], uid: &str) -> String;

    /// Seal `{secret_key, cookies}` with AES-256-GCM (AAD = `uid`).
    fn encrypt_session_secrets(
        &self,
        master_key: &[u8; 32],
        uid: &str,
        secret_key: &str,
        cookies: &str,
    ) -> DomainResult<String>;

    /// Unseal `{secret_key, cookies}` encrypted with AES-256-GCM (AAD = `uid`).
    fn decrypt_session_secrets(
        &self,
        master_key: &[u8; 32],
        uid: &str,
        encoded: &str,
    ) -> DomainResult<(String, String)>;

    /// Hash a hidden-conversation passcode with Argon2id, returning `(salt_hex, hash)`.
    fn hash_pin_argon2id(&self, pin: &str) -> DomainResult<(String, String)>;

    /// Verify a hidden-conversation passcode. Returns `(matched, needs_legacy_md5_upgrade)`.
    fn verify_pin_hash(&self, salt: &str, stored_hash: &str, pin: &str) -> (bool, bool);

    /// Enforce `0700`/`0600` permissions on `data_dir` and purge legacy plaintext cookie files.
    fn harden_data_dir(&self, data_dir: &Path);
}
