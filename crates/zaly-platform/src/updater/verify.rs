//! Cryptographic integrity verification (SHA-256 + Ed25519 via `ring`) and payload caps.

use base64::Engine as _;
use sha2::{Digest, Sha256};

/// Maximum update package size cap (512 MiB) to prevent disk exhaustion while streaming.
pub const MAX_UPDATE_BYTES: u64 = 512 * 1024 * 1024;

/// Ed25519 public key (32 bytes, standard Base64-encoded) embedded during CI release builds
/// via the compile-time environment variable `ZALY_UPDATER_PUBKEY`.
pub const EMBEDDED_PUBKEY_B64: Option<&str> = option_env!("ZALY_UPDATER_PUBKEY");

/// Compute lowercase hexadecimal SHA-256 digest for `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    digest_to_hex(hasher.finalize())
}

pub(crate) fn digest_to_hex(digest: impl IntoIterator<Item = u8>) -> String {
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Verify that `actual_hex` matches `expected_hex` (64-char hex SHA-256 digest).
pub fn verify_sha256_hex(actual_hex: &str, expected_hex: &str) -> Result<(), String> {
    let exp = expected_hex.trim().to_ascii_lowercase();
    if exp.len() != 64 || !exp.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid SHA-256 checksum format in update manifest".into());
    }
    if actual_hex.eq_ignore_ascii_case(&exp) {
        Ok(())
    } else {
        Err("Downloaded update package failed SHA-256 checksum verification".into())
    }
}

/// Build the canonical domain-separated Ed25519 signing payload binding release metadata
/// to the artifact digest: `"zaly-updater-v1\n{version}\n{platform_key}\n{size}\n{sha256_lower}"`.
pub fn manifest_signing_payload(
    version: &str,
    platform_key: &str,
    size: u64,
    sha256_hex: &str,
) -> String {
    let ver = version.trim().trim_start_matches(['v', 'V']);
    let plat = platform_key.trim();
    let digest = sha256_hex.trim().to_ascii_lowercase();
    format!("zaly-updater-v1\n{ver}\n{plat}\n{size}\n{digest}")
}

/// Verify the Ed25519 signature over the domain-separated canonical manifest payload
/// (`version`, `platform_key`, `size`, `sha256_hex`) using `ring`.
pub fn verify_ed25519_signature(
    version: &str,
    platform_key: &str,
    size: u64,
    sha256_hex: &str,
    sig_b64: &str,
    pubkey_b64: &str,
) -> Result<(), String> {
    let ver = version.trim().trim_start_matches(['v', 'V']);
    let plat = platform_key.trim();
    if ver.is_empty() || plat.is_empty() || size == 0 || size > MAX_UPDATE_BYTES {
        return Err("Invalid release metadata in Ed25519 verification".into());
    }
    let digest = sha256_hex.trim().to_ascii_lowercase();
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid SHA-256 digest in Ed25519 verification".into());
    }
    let pub_bytes = base64::engine::general_purpose::STANDARD
        .decode(pubkey_b64.trim())
        .map_err(|_| "Invalid Ed25519 public key encoding".to_string())?;
    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(sig_b64.trim())
        .map_err(|_| "Invalid Ed25519 signature encoding".to_string())?;
    let payload = manifest_signing_payload(ver, plat, size, &digest);
    let key = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &pub_bytes);
    key.verify(payload.as_bytes(), &sig_bytes).map_err(|_| {
        "Ed25519 signature verification failed — aborting update for safety".to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};

    #[test]
    fn sha256_and_ed25519_verification_roundtrip() {
        let payload = b"zaly-release-binary-bytes";
        let size = payload.len() as u64;
        let digest = sha256_hex(payload);
        assert!(verify_sha256_hex(&digest, &digest).is_ok());
        assert!(verify_sha256_hex(&digest, &"0".repeat(64)).is_err());

        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let msg = manifest_signing_payload("1.0.1", "linux-x86_64-appimage", size, &digest);
        let sig = kp.sign(msg.as_bytes());
        let pub_b64 = base64::engine::general_purpose::STANDARD.encode(kp.public_key().as_ref());
        let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.as_ref());

        assert!(
            verify_ed25519_signature(
                "1.0.1",
                "linux-x86_64-appimage",
                size,
                &digest,
                &sig_b64,
                &pub_b64
            )
            .is_ok()
        );
        // Digest mismatch, version downgrade swap, platform swap, and size swap must all fail.
        assert!(
            verify_ed25519_signature(
                "1.0.1",
                "linux-x86_64-appimage",
                size,
                &"f".repeat(64),
                &sig_b64,
                &pub_b64
            )
            .is_err()
        );
        assert!(
            verify_ed25519_signature(
                "2.0.0",
                "linux-x86_64-appimage",
                size,
                &digest,
                &sig_b64,
                &pub_b64
            )
            .is_err()
        );
        assert!(
            verify_ed25519_signature(
                "1.0.1",
                "windows-x86_64-zip",
                size,
                &digest,
                &sig_b64,
                &pub_b64
            )
            .is_err()
        );
        assert!(
            verify_ed25519_signature(
                "1.0.1",
                "linux-x86_64-appimage",
                size + 1,
                &digest,
                &sig_b64,
                &pub_b64
            )
            .is_err()
        );
    }
}
