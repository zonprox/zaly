//! Generate `latest.json` and `SHA256SUMS.txt` for Zaly auto-updater releases (`cargo xtask release-manifest`).
//!
//! Pure-Rust replacement for `scripts/generate-latest-json.py` using `ring` and `sha2`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::signature::Ed25519KeyPair;
use serde::Serialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

#[derive(Debug, Serialize)]
struct PlatformEntry {
    url: String,
    sha256: String,
    size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    sig: Option<String>,
}

#[derive(Debug, Serialize)]
struct ReleaseManifest {
    version: String,
    notes: String,
    pub_date: String,
    release_url: String,
    platforms: BTreeMap<String, PlatformEntry>,
}

struct Options {
    version: String,
    repo: String,
    assets_dir: PathBuf,
    notes: String,
    require_signing: bool,
}

pub fn run(args: &[String]) -> Result<()> {
    let opts = parse_args(args)?;
    let raw_secret = std::env::var("UPDATER_SIGNING_KEY").unwrap_or_default();
    generate_manifest(&opts, &raw_secret)
}

fn parse_args(args: &[String]) -> Result<Options> {
    let mut version: Option<String> = None;
    let mut repo = "zonprox/zaly".to_string();
    let mut assets_dir: Option<PathBuf> = None;
    let mut notes = String::new();
    let mut require_signing = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--version" => {
                i += 1;
                version = Some(
                    args.get(i)
                        .ok_or_else(|| anyhow!("--version requires a value"))?
                        .clone(),
                );
            }
            "--repo" => {
                i += 1;
                repo = args
                    .get(i)
                    .ok_or_else(|| anyhow!("--repo requires a value"))?
                    .clone();
            }
            "--assets-dir" => {
                i += 1;
                assets_dir = Some(PathBuf::from(
                    args.get(i)
                        .ok_or_else(|| anyhow!("--assets-dir requires a value"))?,
                ));
            }
            "--notes" => {
                i += 1;
                notes = args
                    .get(i)
                    .ok_or_else(|| anyhow!("--notes requires a value"))?
                    .clone();
            }
            "--require-signing" => {
                require_signing = true;
            }
            other => bail!("unknown argument for release-manifest: {other}"),
        }
        i += 1;
    }

    Ok(Options {
        version: version.ok_or_else(|| anyhow!("--version is required"))?,
        repo,
        assets_dir: assets_dir.ok_or_else(|| anyhow!("--assets-dir is required"))?,
        notes,
        require_signing,
    })
}

fn generate_manifest(opts: &Options, raw_secret: &str) -> Result<()> {
    let version = opts.version.trim_start_matches(['v', 'V']).to_string();
    if version.is_empty() {
        bail!("--version must not be empty");
    }
    let tag = format!("v{version}");

    if !opts.assets_dir.is_dir() {
        bail!("assets directory not found: {}", opts.assets_dir.display());
    }

    let signer = load_ed25519_signer(raw_secret)?;
    if opts.require_signing && signer.is_none() {
        bail!("UPDATER_SIGNING_KEY is required when --require-signing is set");
    }

    let mut entries: Vec<PathBuf> = fs::read_dir(&opts.assets_dir)
        .with_context(|| format!("failed to read {}", opts.assets_dir.display()))?
        .filter_map(|e| e.ok().map(|v| v.path()))
        .filter(|p| p.is_file())
        .collect();
    entries.sort();

    let mut platforms = BTreeMap::new();
    let mut checksum_lines = Vec::new();

    for path in entries {
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if matches!(name, "latest.json" | "SHA256SUMS.txt") {
            continue;
        }

        let digest = sha256_file(&path)?;
        checksum_lines.push(format!("{digest}  {name}"));

        let Some(plat_key) = match_platform_key(name) else {
            continue;
        };
        let size = fs::metadata(&path)?.len();
        let sig = signer.as_ref().map(|kp| {
            let payload = manifest_signing_payload(&version, plat_key, size, &digest);
            STANDARD.encode(kp.sign(payload.as_bytes()).as_ref())
        });

        platforms.insert(
            plat_key.to_string(),
            PlatformEntry {
                url: format!(
                    "https://github.com/{}/releases/download/{tag}/{name}",
                    opts.repo
                ),
                sha256: digest,
                size,
                sig,
            },
        );
    }

    let now = OffsetDateTime::now_utc()
        .replace_nanosecond(0)
        .map_err(|e| anyhow!("invalid UTC timestamp: {e}"))?;
    let pub_date = now.format(&Rfc3339)?;

    let manifest = ReleaseManifest {
        version,
        notes: opts.notes.trim().to_string(),
        pub_date,
        release_url: format!("https://github.com/{}/releases/tag/{tag}", opts.repo),
        platforms,
    };

    let manifest_json = format!("{}\n", serde_json::to_string_pretty(&manifest)?);
    fs::write(opts.assets_dir.join("latest.json"), manifest_json)?;

    let mut sums = checksum_lines.join("\n");
    if !sums.is_empty() {
        sums.push('\n');
    }
    fs::write(opts.assets_dir.join("SHA256SUMS.txt"), sums)?;

    let keys: Vec<&str> = manifest.platforms.keys().map(String::as_str).collect();
    println!("Generated latest.json for {tag} with platforms: {keys:?}");
    Ok(())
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

fn sha256_file(path: &Path) -> Result<String> {
    let mut reader = BufReader::new(
        File::open(path).with_context(|| format!("failed to open {}", path.display()))?,
    );
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn load_ed25519_signer(raw_secret: &str) -> Result<Option<Ed25519KeyPair>> {
    let secret = raw_secret.trim();
    if secret.is_empty() {
        return Ok(None);
    }

    if secret.starts_with("-----BEGIN") {
        let body: String = secret
            .lines()
            .filter(|l| !l.trim().starts_with("-----"))
            .map(str::trim)
            .collect();
        let der = STANDARD
            .decode(body)
            .context("failed to base64-decode Ed25519 PEM private key")?;
        let kp = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&der).map_err(|_| {
            anyhow!("UPDATER_SIGNING_KEY PEM must be a valid Ed25519 PKCS#8 private key")
        })?;
        return Ok(Some(kp));
    }

    let raw = STANDARD
        .decode(secret)
        .context("failed to base64-decode UPDATER_SIGNING_KEY")?;
    let seed = match raw.len() {
        32 => &raw[..],
        64 => &raw[..32],
        n => bail!("UPDATER_SIGNING_KEY decoded to {n} bytes; expected 32-byte raw seed or PEM"),
    };
    let kp = Ed25519KeyPair::from_seed_unchecked(seed)
        .map_err(|_| anyhow!("failed to construct Ed25519 keypair from seed"))?;
    Ok(Some(kp))
}

pub fn match_platform_key(filename: &str) -> Option<&'static str> {
    let low = filename.to_ascii_lowercase();
    if low.ends_with(".appimage") {
        return Some(if low.contains("aarch64") || low.contains("arm64") {
            "linux-aarch64-appimage"
        } else {
            "linux-x86_64-appimage"
        });
    }
    if low.contains("windows") && low.ends_with(".zip") {
        return Some(if low.contains("arm64") || low.contains("aarch64") {
            "windows-aarch64-zip"
        } else {
            "windows-x86_64-zip"
        });
    }
    if low.contains("macos") && low.ends_with(".app.tar.gz") {
        return Some(if low.contains("arm64") || low.contains("aarch64") {
            "macos-aarch64-tar"
        } else {
            "macos-x86_64-tar"
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater_keys::generate_keypair_b64;
    use ring::signature::{ED25519, UnparsedPublicKey};

    #[test]
    fn matches_all_supported_platform_filenames() {
        assert_eq!(
            match_platform_key("Zaly-1.0.1-x86_64.AppImage"),
            Some("linux-x86_64-appimage")
        );
        assert_eq!(
            match_platform_key("Zaly-1.0.1-aarch64.AppImage"),
            Some("linux-aarch64-appimage")
        );
        assert_eq!(
            match_platform_key("zaly-windows-x64.zip"),
            Some("windows-x86_64-zip")
        );
        assert_eq!(
            match_platform_key("Zaly-macos-arm64.app.tar.gz"),
            Some("macos-aarch64-tar")
        );
        assert_eq!(
            match_platform_key("Zaly-macos-x64.app.tar.gz"),
            Some("macos-x86_64-tar")
        );
        assert_eq!(match_platform_key("zaly_1.0.1_amd64.deb"), None);
    }

    #[test]
    fn signed_manifest_roundtrip_verifies_with_ring() {
        let (priv_b64, pub_b64) = generate_keypair_b64().unwrap();
        let tmp = std::env::temp_dir().join(format!("zaly-xtask-manifest-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(
            tmp.join("Zaly-1.0.1-x86_64.AppImage"),
            b"fake appimage bytes",
        )
        .unwrap();
        fs::write(tmp.join("zaly_1.0.1_amd64.deb"), b"fake deb bytes").unwrap();

        let opts = Options {
            version: "v1.0.1".into(),
            repo: "zonprox/zaly".into(),
            assets_dir: tmp.clone(),
            notes: "Test release".into(),
            require_signing: true,
        };
        generate_manifest(&opts, &priv_b64).unwrap();

        let latest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(tmp.join("latest.json")).unwrap()).unwrap();
        assert_eq!(latest["version"], "1.0.1");
        let entry = &latest["platforms"]["linux-x86_64-appimage"];
        let sha = entry["sha256"].as_str().unwrap();
        let size = entry["size"].as_u64().unwrap();
        let sig_b64 = entry["sig"].as_str().unwrap();
        let sig = STANDARD.decode(sig_b64).unwrap();
        let pub_raw = STANDARD.decode(&pub_b64).unwrap();
        let verifier = UnparsedPublicKey::new(&ED25519, &pub_raw);
        let payload = manifest_signing_payload("1.0.1", "linux-x86_64-appimage", size, sha);
        verifier.verify(payload.as_bytes(), &sig).unwrap();

        // Swapping version, platform_key, or size must fail verification.
        assert!(
            verifier
                .verify(
                    manifest_signing_payload("1.0.2", "linux-x86_64-appimage", size, sha)
                        .as_bytes(),
                    &sig
                )
                .is_err()
        );
        assert!(
            verifier
                .verify(
                    manifest_signing_payload("1.0.1", "windows-x86_64-zip", size, sha).as_bytes(),
                    &sig
                )
                .is_err()
        );
        assert!(
            verifier
                .verify(
                    manifest_signing_payload("1.0.1", "linux-x86_64-appimage", size + 1, sha)
                        .as_bytes(),
                    &sig
                )
                .is_err()
        );

        let sums = fs::read_to_string(tmp.join("SHA256SUMS.txt")).unwrap();
        assert!(sums.contains("Zaly-1.0.1-x86_64.AppImage"));
        assert!(sums.contains("zaly_1.0.1_amd64.deb"));

        fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn require_signing_fails_closed_when_key_missing() {
        let tmp = std::env::temp_dir().join(format!("zaly-xtask-nosign-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let opts = Options {
            version: "1.0.1".into(),
            repo: "zonprox/zaly".into(),
            assets_dir: tmp.clone(),
            notes: String::new(),
            require_signing: true,
        };
        assert!(generate_manifest(&opts, "").is_err());
        fs::remove_dir_all(&tmp).unwrap();
    }
}
