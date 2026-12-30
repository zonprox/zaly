//! Pure-Rust cross-platform auto-updater for Zaly (Linux / Windows / macOS).
//!
//! Workflow:
//! 1. Fetch `latest.json` from GitHub Releases (`zonprox/zaly`), falling back to the GitHub
//!    Releases API when `latest.json` is absent.
//! 2. Compare versions using SemVer (`semver::Version`).
//! 3. Stream the platform package into `<data_dir>/updates/` using a redirect-verifying HTTPS
//!    client enforcing GitHub Releases allowlists and `MAX_UPDATE_BYTES = 512 MiB`.
//! 4. Verify mandatory `SHA-256` and `Ed25519` signature (whenever `ZALY_UPDATER_PUBKEY` is
//!    configured/embedded).
//! 5. Atomically swap user-writable installs (`LinuxAppImage`, `PortableBinary`, `MacAppBundle`)
//!    and refuse `SystemPackage`.

pub mod install;
pub mod manifest;
pub mod verify;

use std::fs;
use std::future::Future;
use std::io::{Read as _, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use zalo_domain::config::ZalyAppConfig;
use zalo_domain::error::{DomainError, DomainResult};
use zalo_domain::model::settings::{InstallKind, UpdatePhase, UpdateRelease, UpdateState};
use zalo_domain::ports::platform::UpdaterPort;

pub use install::{apply_and_relaunch, cleanup_stale_update_files, detect_install_kind};
pub use manifest::{
    CURRENT_VERSION, CheckOutcome, GITHUB_REPO, GITHUB_URL, ISSUES_URL, LATEST_API_URL,
    LATEST_MANIFEST_URL, RELEASES_URL, current_platform_key, effective_manifest_url,
    is_allowed_download_redirect_url, is_allowed_download_url, is_allowed_initial_download_url,
    is_allowed_metadata_url, is_allowed_release_url, is_newer_version, normalize_version,
    parse_manifest,
};
pub use verify::{
    EMBEDDED_PUBKEY_B64, MAX_UPDATE_BYTES, manifest_signing_payload, sha256_hex,
    verify_ed25519_signature, verify_sha256_hex,
};

/// Maximum update manifest / GitHub Releases API JSON response size (1 MiB).
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;

use manifest::{GithubLatestRelease, compact_release_notes, url_asset_extension};
use verify::digest_to_hex;

static TLS_INIT: OnceLock<()> = OnceLock::new();

/// Install the process-wide `rustls` `aws-lc-rs` (post-quantum) crypto provider idempotently.
pub fn ensure_tls_provider() {
    TLS_INIT.get_or_init(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

fn build_custom_manifest_http_client(timeout: Duration) -> Result<reqwest::Client, String> {
    ensure_tls_provider();
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("Too many redirects");
        }
        if attempt.url().scheme() != "https"
            || !attempt.url().username().is_empty()
            || attempt.url().password().is_some()
        {
            return attempt.error("Redirect to non-HTTPS or credentialed URL is forbidden");
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .user_agent(format!("zaly/{CURRENT_VERSION}"))
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10))
        .redirect(policy)
        .build()
        .map_err(|e| format!("Failed to initialize HTTP client: {e}"))
}

async fn read_bounded_response_text(
    mut resp: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<String, String> {
    if resp
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return Err(format!("{label} exceeded maximum allowed size"));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Failed to read {label}: {e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("{label} exceeded maximum allowed size"));
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|e| format!("Invalid UTF-8 in {label}: {e}"))
}

/// Dedicated HTTP client for GitHub Releases metadata checks: enforce the HTTPS allowlist on
/// every redirect hop.
fn build_metadata_http_client(timeout: Duration) -> Result<reqwest::Client, String> {
    ensure_tls_provider();
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 8 {
            return attempt.error("Too many redirects while checking for updates");
        }
        if !is_allowed_metadata_url(attempt.url().as_str()) {
            return attempt.error("Update metadata redirect to disallowed host or scheme");
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .user_agent(format!("zaly/{CURRENT_VERSION}"))
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10))
        .redirect(policy)
        .build()
        .map_err(|e| format!("Failed to initialize update metadata HTTP client: {e}"))
}

/// Dedicated HTTP client for update package downloads: enforce the HTTPS allowlist on every
/// redirect hop.
fn build_download_http_client(timeout: Duration) -> Result<reqwest::Client, String> {
    ensure_tls_provider();
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 8 {
            return attempt.error("Too many redirects while downloading update package");
        }
        if !is_allowed_download_redirect_url(attempt.url().as_str()) {
            return attempt.error("Update download redirect to disallowed host or scheme");
        }
        attempt.follow()
    });
    reqwest::Client::builder()
        .user_agent(format!("zaly/{CURRENT_VERSION}"))
        .timeout(timeout)
        .connect_timeout(Duration::from_secs(10))
        .redirect(policy)
        .build()
        .map_err(|e| format!("Failed to initialize update download HTTP client: {e}"))
}

/// Check for a new release from `latest.json` (soft fallback to GitHub Releases API on 404).
pub async fn check_for_updates(
    override_manifest_url: Option<&str>,
) -> Result<CheckOutcome, String> {
    let plat_key = current_platform_key();
    let (manifest_url, is_custom_manifest) = effective_manifest_url(override_manifest_url);
    let manifest_client = if is_custom_manifest {
        build_custom_manifest_http_client(Duration::from_secs(15))?
    } else {
        build_metadata_http_client(Duration::from_secs(15))?
    };

    let resp = manifest_client
        .get(&manifest_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|e| format!("Failed to connect to update server: {e}"))?;

    if resp.status().is_success() {
        let body = read_bounded_response_text(resp, MAX_MANIFEST_BYTES, "update manifest").await?;
        let release = parse_manifest(&body, plat_key)?;
        return if is_newer_version(CURRENT_VERSION, &release.version) {
            Ok(CheckOutcome::Available(Box::new(release)))
        } else {
            Ok(CheckOutcome::UpToDate)
        };
    }

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        let api_client = build_metadata_http_client(Duration::from_secs(15))?;
        let api_resp = api_client
            .get(LATEST_API_URL)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .send()
            .await
            .map_err(|e| format!("Failed to query GitHub Releases API: {e}"))?;
        if api_resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(CheckOutcome::UpToDate);
        }
        if !api_resp.status().is_success() {
            return Err(format!(
                "Update server returned HTTP error {}",
                api_resp.status()
            ));
        }
        let api_body = read_bounded_response_text(
            api_resp,
            MAX_MANIFEST_BYTES,
            "GitHub Releases API metadata",
        )
        .await?;
        let gh: GithubLatestRelease = serde_json::from_str(&api_body)
            .map_err(|e| format!("Failed to parse GitHub Release metadata: {e}"))?;
        let version = normalize_version(&gh.tag_name).to_string();
        if !is_newer_version(CURRENT_VERSION, &version) {
            return Ok(CheckOutcome::UpToDate);
        }
        let release_url = if is_allowed_release_url(&gh.html_url) {
            gh.html_url.trim().to_string()
        } else {
            format!("{RELEASES_URL}/tag/v{version}")
        };
        return Ok(CheckOutcome::Available(Box::new(UpdateRelease {
            version,
            notes: compact_release_notes(&gh.body),
            pub_date: gh.published_at,
            release_url,
            asset_url: None,
            sha256: None,
            signature: None,
            size_bytes: None,
            platform_key: plat_key.to_string(),
        })));
    }

    Err(format!(
        "Update check failed (HTTP {})",
        resp.status().as_u16()
    ))
}

/// Verify mandatory SHA-256 checksum, exact byte size, and mandatory domain-separated Ed25519
/// signature for a staged payload. Always fails closed when `pubkey_b64` is unset or empty.
pub fn verify_payload(
    actual_hex: &str,
    actual_size: u64,
    release: &UpdateRelease,
    pubkey_b64: Option<&str>,
) -> Result<(), String> {
    let Some(expected) = release
        .sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err("Release manifest is missing mandatory SHA-256 checksum".into());
    };
    verify_sha256_hex(actual_hex, expected)?;

    let Some(expected_size) = release.size_bytes else {
        return Err("Release manifest is missing mandatory package byte size".into());
    };
    if expected_size == 0 || expected_size > MAX_UPDATE_BYTES {
        return Err("Release manifest package size is out of bounds".into());
    }
    if actual_size != expected_size {
        return Err(format!(
            "Downloaded update package size ({actual_size}) does not match manifest ({expected_size})"
        ));
    }

    let Some(pubkey) = pubkey_b64.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(
            "Auto-updater public signing key (ZALY_UPDATER_PUBKEY) is not embedded in this build"
                .into(),
        );
    };
    let Some(sig) = release.signature.as_deref() else {
        return Err("Release manifest is missing mandatory Ed25519 signature".into());
    };
    verify_ed25519_signature(
        &release.version,
        &release.platform_key,
        expected_size,
        actual_hex,
        sig,
        pubkey,
    )?;
    Ok(())
}

/// Re-read and cryptographically verify `staged_path` from disk right before installation to
/// defeat TOCTOU file swaps inside `<data_dir>/updates`.
pub fn verify_staged_file(
    staged_path: &Path,
    updates_dir: &Path,
    release: &UpdateRelease,
    pubkey_b64: Option<&str>,
) -> Result<(), String> {
    let md = fs::symlink_metadata(staged_path)
        .map_err(|e| format!("Failed to inspect staged update file: {e}"))?;
    if md.file_type().is_symlink() || !md.is_file() {
        return Err("Staged update path is not a regular file".into());
    }
    if let (Ok(canon_dir), Ok(canon_file)) =
        (updates_dir.canonicalize(), staged_path.canonicalize())
        && !canon_file.starts_with(&canon_dir)
    {
        return Err("Staged update path escapes updates staging directory".into());
    }
    let mut file = fs::File::open(staged_path)
        .map_err(|e| format!("Failed to open staged update file for verification: {e}"))?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed to read staged update file: {e}"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_UPDATE_BYTES {
            return Err("Staged update file exceeds maximum allowed size".into());
        }
        hasher.update(&buf[..n]);
    }
    let actual_hex = digest_to_hex(hasher.finalize());
    verify_payload(&actual_hex, total, release, pubkey_b64)
}

/// Download the update package into `updates_dir`, verify mandatory SHA-256 and Ed25519 signature,
/// and return the staged file path.
pub async fn download_and_verify<F>(
    release: &UpdateRelease,
    updates_dir: &Path,
    pubkey_b64: Option<&str>,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: Fn(u64, u64) + Send + Sync + 'static,
{
    let Some(url) = release.asset_url.as_deref() else {
        return Err(
            "Release does not include an automatic update package for this platform".into(),
        );
    };
    if !is_allowed_initial_download_url(url) {
        return Err("Update download URL is not permitted".into());
    }
    let client = build_download_http_client(Duration::from_secs(300))?;
    download_and_verify_with_client(
        &client,
        url,
        release,
        updates_dir,
        pubkey_b64,
        MAX_UPDATE_BYTES,
        on_progress,
    )
    .await
}

async fn download_and_verify_with_client<F>(
    client: &reqwest::Client,
    url: &str,
    release: &UpdateRelease,
    updates_dir: &Path,
    pubkey_b64: Option<&str>,
    max_bytes: u64,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: Fn(u64, u64) + Send + Sync + 'static,
{
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Failed to download update package: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "Failed to download update package (HTTP {})",
            resp.status().as_u16()
        ));
    }

    if resp.content_length().is_some_and(|len| len > max_bytes) {
        return Err(format!(
            "Update package exceeds maximum allowed size ({})",
            format_mb(max_bytes)
        ));
    }

    let total = resp.content_length().or(release.size_bytes).unwrap_or(0);

    crate::process::harden_data_dir(updates_dir)
        .map_err(|e| format!("Updates staging directory failed security check: {e}"))?;

    let ext = url_asset_extension(url);
    let nonce = crate::process::random_hex_128()?;
    let tmp_path = updates_dir.join(format!("zaly-{}.{nonce}.part", release.version));
    let final_path = updates_dir.join(format!("zaly-{}{}", release.version, ext));

    let mut file_opts = fs::OpenOptions::new();
    file_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        file_opts.mode(0o600);
    }
    let mut file = file_opts
        .open(&tmp_path)
        .map_err(|e| format!("Failed to create temporary update file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Error while streaming update package: {e}"))?
    {
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > max_bytes {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "Update package exceeded maximum allowed size ({})",
                format_mb(max_bytes)
            ));
        }
        file.write_all(&chunk)
            .map_err(|e| format!("Failed to write update chunk to disk: {e}"))?;
        hasher.update(&chunk);
        if last_emit.elapsed() >= Duration::from_millis(80) {
            on_progress(downloaded, total);
            last_emit = Instant::now();
        }
    }
    file.flush()
        .map_err(|e| format!("Failed to flush update file to disk: {e}"))?;
    drop(file);
    on_progress(downloaded, total.max(downloaded));

    let actual_hex = digest_to_hex(hasher.finalize());
    if let Err(err) = verify_payload(&actual_hex, downloaded, release, pubkey_b64) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    let _ = fs::remove_file(&final_path);
    fs::rename(&tmp_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        format!("Failed to finalize staged update file: {e}")
    })?;
    crate::process::set_file_mode_0600(&final_path);

    Ok(final_path)
}

/// Compact local `HH:MM` format for status lines.
pub fn now_hhmm() -> String {
    time::OffsetDateTime::now_local()
        .ok()
        .map(|dt| format!("{:02}:{:02}", dt.hour(), dt.minute()))
        .unwrap_or_default()
}

pub fn format_mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// Instance-owned auto-updater service implementing [`UpdaterPort`].
#[derive(Debug)]
pub struct UpdaterService {
    updates_dir: PathBuf,
    manifest_override: Option<String>,
    pubkey_b64: Option<String>,
    state: Mutex<UpdateState>,
}

impl UpdaterService {
    pub fn new(data_dir: &Path, app_config: &ZalyAppConfig) -> Self {
        let install_kind = detect_install_kind();
        let initial = UpdateState {
            phase: UpdatePhase::Idle,
            last_checked_hm: None,
            install_kind,
        };
        Self {
            updates_dir: crate::paths::updates_dir(data_dir),
            manifest_override: app_config.update_manifest_url.clone(),
            pubkey_b64: app_config
                .updater_pubkey_b64
                .or(EMBEDDED_PUBKEY_B64)
                .map(str::to_string),
            state: Mutex::new(initial),
        }
    }

    pub fn install_kind(&self) -> InstallKind {
        self.state
            .lock()
            .map(|s| s.install_kind.clone())
            .unwrap_or(InstallKind::SystemPackage)
    }

    pub fn cleanup_stale_files(&self) {
        cleanup_stale_update_files(&self.updates_dir);
    }

    pub async fn check_for_updates_async(&self) -> DomainResult<Option<UpdateRelease>> {
        if let Ok(mut s) = self.state.lock() {
            s.phase = UpdatePhase::Checking;
        }
        match check_for_updates(self.manifest_override.as_deref()).await {
            Ok(CheckOutcome::Available(rel)) => {
                let rel = *rel;
                if let Ok(mut s) = self.state.lock() {
                    s.last_checked_hm = Some(now_hhmm());
                    s.phase = UpdatePhase::Available(rel.clone());
                }
                Ok(Some(rel))
            }
            Ok(CheckOutcome::UpToDate) => {
                if let Ok(mut s) = self.state.lock() {
                    s.last_checked_hm = Some(now_hhmm());
                    s.phase = UpdatePhase::UpToDate;
                }
                Ok(None)
            }
            Err(err) => {
                if let Ok(mut s) = self.state.lock() {
                    s.phase = UpdatePhase::Error(err.clone());
                }
                Err(DomainError::Network(err))
            }
        }
    }

    pub async fn download_and_verify_async<F>(
        &self,
        release: &UpdateRelease,
        on_progress: F,
    ) -> DomainResult<PathBuf>
    where
        F: Fn(u64, u64) + Send + Sync + 'static,
    {
        if let Ok(mut s) = self.state.lock() {
            s.phase = UpdatePhase::Downloading {
                release: release.clone(),
                downloaded: 0,
                total: release.size_bytes.unwrap_or(0),
            };
        }
        match download_and_verify(
            release,
            &self.updates_dir,
            self.pubkey_b64.as_deref(),
            on_progress,
        )
        .await
        {
            Ok(path) => {
                if let Ok(mut s) = self.state.lock() {
                    s.phase = UpdatePhase::ReadyToRestart {
                        release: release.clone(),
                        staged_path: path.clone(),
                    };
                }
                Ok(path)
            }
            Err(err) => {
                if let Ok(mut s) = self.state.lock() {
                    s.phase = UpdatePhase::Error(err.clone());
                }
                Err(DomainError::Validation(err))
            }
        }
    }
}

fn run_blocking_future<F, T>(fut: F) -> DomainResult<T>
where
    F: Future<Output = DomainResult<T>> + Send + 'static,
    T: Send + 'static,
{
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| DomainError::Other(format!("Failed to create updater runtime: {e}")))?;
        rt.block_on(fut)
    })
    .join()
    .map_err(|_| DomainError::Other("Updater worker thread panicked".into()))?
}

impl UpdaterPort for UpdaterService {
    fn current_state(&self) -> UpdateState {
        self.state
            .lock()
            .map(|s| s.clone())
            .unwrap_or_else(|_| UpdateState {
                phase: UpdatePhase::Idle,
                last_checked_hm: None,
                install_kind: InstallKind::SystemPackage,
            })
    }

    fn check_for_updates(&self) -> DomainResult<Option<UpdateRelease>> {
        let override_url = self.manifest_override.clone();
        let res = run_blocking_future(async move {
            check_for_updates(override_url.as_deref())
                .await
                .map_err(DomainError::Network)
        });
        match res {
            Ok(CheckOutcome::Available(rel)) => {
                let rel = *rel;
                if let Ok(mut s) = self.state.lock() {
                    s.last_checked_hm = Some(now_hhmm());
                    s.phase = UpdatePhase::Available(rel.clone());
                }
                Ok(Some(rel))
            }
            Ok(CheckOutcome::UpToDate) => {
                if let Ok(mut s) = self.state.lock() {
                    s.last_checked_hm = Some(now_hhmm());
                    s.phase = UpdatePhase::UpToDate;
                }
                Ok(None)
            }
            Err(err) => {
                if let Ok(mut s) = self.state.lock() {
                    s.phase = UpdatePhase::Error(err.to_string());
                }
                Err(err)
            }
        }
    }

    fn download_update(&self, release: &UpdateRelease) -> DomainResult<PathBuf> {
        let rel = release.clone();
        let dir = self.updates_dir.clone();
        let pubkey = self.pubkey_b64.clone();
        if let Ok(mut s) = self.state.lock() {
            s.phase = UpdatePhase::Downloading {
                release: rel.clone(),
                downloaded: 0,
                total: rel.size_bytes.unwrap_or(0),
            };
        }
        let res = run_blocking_future(async move {
            download_and_verify(&rel, &dir, pubkey.as_deref(), |_, _| {})
                .await
                .map_err(DomainError::Validation)
        });
        match res {
            Ok(path) => {
                if let Ok(mut s) = self.state.lock() {
                    s.phase = UpdatePhase::ReadyToRestart {
                        release: release.clone(),
                        staged_path: path.clone(),
                    };
                }
                Ok(path)
            }
            Err(err) => {
                if let Ok(mut s) = self.state.lock() {
                    s.phase = UpdatePhase::Error(err.to_string());
                }
                Err(err)
            }
        }
    }

    fn apply_and_restart(&self, release: &UpdateRelease, staged_path: &Path) -> DomainResult<()> {
        let kind = self.install_kind();
        if kind == InstallKind::SystemPackage {
            return Err(DomainError::Other(
                "System package installations must be updated through the OS package manager or GitHub Releases"
                    .into(),
            ));
        }
        verify_staged_file(
            staged_path,
            &self.updates_dir,
            release,
            self.pubkey_b64.as_deref(),
        )
        .map_err(|err| {
            if let Ok(mut s) = self.state.lock() {
                s.phase = UpdatePhase::Error(err.clone());
            }
            DomainError::Validation(err)
        })?;
        if let Ok(mut s) = self.state.lock() {
            s.phase = UpdatePhase::Applying(release.clone());
        }
        apply_and_relaunch(&kind, staged_path, &self.updates_dir).map_err(|err| {
            if let Ok(mut s) = self.state.lock() {
                s.phase = UpdatePhase::Error(err.clone());
            }
            DomainError::Other(err)
        })
    }
}

#[cfg(test)]
mod tests;
