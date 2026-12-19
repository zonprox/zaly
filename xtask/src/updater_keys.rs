//! Ed25519 keypair generator for Zaly auto-updater release signing (`cargo xtask gen-updater-keys`).
//!
//! Pure-Rust replacement for `scripts/gen-updater-keys.py` using `ring`.

use anyhow::{Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use sha2::{Digest, Sha256};

/// Generate a fresh 32-byte Ed25519 private seed + 32-byte public key, self-tested via `ring`.
pub fn generate_keypair_b64() -> Result<(String, String)> {
    let rng = SystemRandom::new();
    let mut seed = [0u8; 32];
    rng.fill(&mut seed)
        .map_err(|_| anyhow!("CSPRNG failed while generating Ed25519 seed"))?;

    let keypair = Ed25519KeyPair::from_seed_unchecked(&seed)
        .map_err(|_| anyhow!("failed to construct Ed25519 keypair from random seed"))?;
    let pub_raw = keypair.public_key().as_ref();
    if pub_raw.len() != 32 {
        return Err(anyhow!(
            "unexpected Ed25519 public key length: {}",
            pub_raw.len()
        ));
    }

    // Roundtrip self-test matching the exact SHA-256 hex signature verified by `updater.rs`.
    let sample_digest = hex::encode(Sha256::digest(b"zaly-updater-selftest"));
    let sig = keypair.sign(sample_digest.as_bytes());
    UnparsedPublicKey::new(&ED25519, pub_raw)
        .verify(sample_digest.as_bytes(), sig.as_ref())
        .map_err(|_| anyhow!("Ed25519 keypair roundtrip self-test failed"))?;

    Ok((STANDARD.encode(seed), STANDARD.encode(pub_raw)))
}

pub fn run() -> Result<()> {
    let (priv_b64, pub_b64) = generate_keypair_b64()?;
    println!("=== Zaly Auto-Updater Ed25519 Keypair (Muối) ===\n");
    println!(
        "Add these two values under GitHub -> Settings -> Secrets and variables -> Actions:\n"
    );
    println!("UPDATER_SIGNING_KEY={priv_b64}");
    println!("UPDATER_PUBLIC_KEY={pub_b64}\n");
    println!("(Never commit UPDATER_SIGNING_KEY to git!)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_keypair_has_valid_32_byte_base64_keys() {
        let (priv_b64, pub_b64) = generate_keypair_b64().unwrap();
        let seed = STANDARD.decode(&priv_b64).unwrap();
        let pubk = STANDARD.decode(&pub_b64).unwrap();
        assert_eq!(seed.len(), 32);
        assert_eq!(pubk.len(), 32);
    }
}
