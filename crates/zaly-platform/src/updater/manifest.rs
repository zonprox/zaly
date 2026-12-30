//! GitHub Releases manifest parsing, SemVer comparison, and strict HTTPS allowlists.

use std::collections::HashMap;

use serde::Deserialize;
use zalo_domain::model::settings::UpdateRelease;

pub const GITHUB_REPO: &str = "zonprox/zaly";
pub const GITHUB_URL: &str = "https://github.com/zonprox/zaly";
pub const RELEASES_URL: &str = "https://github.com/zonprox/zaly/releases";
pub const ISSUES_URL: &str = "https://github.com/zonprox/zaly/issues";
pub const LATEST_MANIFEST_URL: &str =
    "https://github.com/zonprox/zaly/releases/latest/download/latest.json";
pub const LATEST_API_URL: &str = "https://api.github.com/repos/zonprox/zaly/releases/latest";

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Result of checking GitHub Releases for a newer version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate,
    Available(Box<UpdateRelease>),
}

#[derive(Debug, Deserialize)]
struct ManifestFile {
    version: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    pub_date: String,
    #[serde(default)]
    release_url: String,
    #[serde(default)]
    platforms: HashMap<String, ManifestPlatform>,
}

#[derive(Debug, Deserialize)]
struct ManifestPlatform {
    url: String,
    #[serde(default)]
    sha256: String,
    #[serde(default)]
    sig: String,
    #[serde(default)]
    size: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct GithubLatestRelease {
    pub tag_name: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub html_url: String,
}

/// Matching platform key in GitHub Releases `latest.json`.
pub fn current_platform_key() -> &'static str {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64-appimage"
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        "linux-aarch64-appimage"
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        "windows-x86_64-zip"
    }
    #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
    {
        "windows-aarch64-zip"
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-aarch64-tar"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x86_64-tar"
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
    )))]
    {
        "unknown"
    }
}

pub fn normalize_version(raw: &str) -> &str {
    raw.trim().trim_start_matches(['v', 'V'])
}

/// SemVer comparison: return `true` if `candidate` is newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let Ok(cur) = semver::Version::parse(normalize_version(current)) else {
        return false;
    };
    let Ok(cand) = semver::Version::parse(normalize_version(candidate)) else {
        return false;
    };
    cand > cur
}

fn has_no_userinfo_or_dotdot(url: &reqwest::Url) -> bool {
    url.username().is_empty()
        && url.password().is_none()
        && url
            .path_segments()
            .is_none_or(|mut segs| !segs.any(|s| s == ".."))
}

/// Only allow opening release notes over HTTPS under the official Zaly GitHub repository.
pub fn is_allowed_release_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" || !has_no_userinfo_or_dotdot(&url) {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if !host.eq_ignore_ascii_case("github.com") {
        return false;
    }
    let prefix = format!("/{GITHUB_REPO}/releases");
    url.path() == prefix || url.path().starts_with(&format!("{prefix}/"))
}

/// Only allow initial update package URLs from official Zaly release downloads on GitHub
/// (`https://github.com/zonprox/zaly/releases/download/...`). Shared CDN hosts
/// (`*.githubusercontent.com`) are permitted ONLY on redirect hops via
/// [`is_allowed_download_redirect_url`].
pub fn is_allowed_initial_download_url(raw: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" || !has_no_userinfo_or_dotdot(&url) {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    if !host.eq_ignore_ascii_case("github.com") {
        return false;
    }
    let prefix = format!("/{GITHUB_REPO}/releases/download/");
    url.path()
        .strip_prefix(&prefix)
        .is_some_and(|rest| !rest.is_empty() && rest.contains('/'))
}

/// Allow official Zaly release download URLs and GitHub release-asset CDN hosts on HTTP
/// redirect hops during package download.
pub fn is_allowed_download_redirect_url(raw: &str) -> bool {
    if is_allowed_initial_download_url(raw) {
        return true;
    }
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" || !has_no_userinfo_or_dotdot(&url) {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    )
}

/// Strict initial download URL allowlist alias.
pub fn is_allowed_download_url(raw: &str) -> bool {
    is_allowed_initial_download_url(raw)
}

/// Only allow checking metadata (`latest.json` or GitHub Releases API) over HTTPS
/// under the Zaly repository and official GitHub release-asset CDN hosts on redirects.
pub fn is_allowed_metadata_url(raw: &str) -> bool {
    if is_allowed_release_url(raw) {
        return true;
    }
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" || !has_no_userinfo_or_dotdot(&url) {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host_lc = host.to_ascii_lowercase();
    if matches!(
        host_lc.as_str(),
        "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    ) {
        return true;
    }
    if host_lc != "api.github.com" {
        return false;
    }
    let prefix = format!("/repos/{GITHUB_REPO}/releases");
    url.path() == prefix || url.path().starts_with(&format!("{prefix}/"))
}

/// Parse and validate `latest.json` for `platform_key`.
pub fn parse_manifest(raw_json: &str, platform_key: &str) -> Result<UpdateRelease, String> {
    let manifest: ManifestFile = serde_json::from_str(raw_json)
        .map_err(|e| format!("Failed to parse update manifest: {e}"))?;
    let version = normalize_version(&manifest.version).to_string();
    if semver::Version::parse(&version).is_err() {
        return Err(format!(
            "Invalid version in update manifest: {}",
            manifest.version
        ));
    }
    let release_url = if is_allowed_release_url(&manifest.release_url) {
        manifest.release_url.trim().to_string()
    } else {
        format!("{RELEASES_URL}/tag/v{version}")
    };

    let plat = manifest.platforms.get(platform_key);
    let (asset_url, sha256, signature, size_bytes) = if let Some(p) = plat {
        if !is_allowed_initial_download_url(&p.url) {
            return Err("Update download URL is not a permitted GitHub Releases URL".into());
        }
        if let Some(sz) = p.size
            && (sz == 0 || sz > super::verify::MAX_UPDATE_BYTES)
        {
            return Err("Update package size in manifest is out of bounds".into());
        }
        (
            Some(p.url.trim().to_string()),
            if p.sha256.trim().is_empty() {
                None
            } else {
                Some(p.sha256.trim().to_string())
            },
            if p.sig.trim().is_empty() {
                None
            } else {
                Some(p.sig.trim().to_string())
            },
            p.size,
        )
    } else {
        (None, None, None, None)
    };

    Ok(UpdateRelease {
        version,
        notes: compact_release_notes(&manifest.notes),
        pub_date: manifest.pub_date.trim().to_string(),
        release_url,
        asset_url,
        sha256,
        signature,
        size_bytes,
        platform_key: platform_key.to_string(),
    })
}

pub(crate) fn compact_release_notes(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim().trim_start_matches(['#', '-', '*', ' ']);
        if !trimmed.is_empty() {
            lines.push(trimmed);
            if lines.len() >= 3 {
                break;
            }
        }
    }
    let joined = lines.join(" · ");
    if joined.chars().count() > 180 {
        let cut: String = joined.chars().take(179).collect();
        format!("{cut}…")
    } else {
        joined
    }
}

/// Allow overriding the manifest URL via `ZALY_UPDATE_MANIFEST_URL` when testing internal builds
/// (accepts only `https://` or `http://127.0.0.1` / `http://localhost` by parsed host).
pub fn effective_manifest_url(override_url: Option<&str>) -> (String, bool) {
    if let Some(custom) = override_url {
        let u = custom.trim();
        if let Ok(parsed) = reqwest::Url::parse(u) {
            let allowed = match (parsed.scheme(), parsed.host_str()) {
                ("https", Some(_)) => true,
                ("http", Some(host)) => {
                    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
                }
                _ => false,
            };
            if allowed {
                return (u.to_string(), true);
            }
        }
    }
    (LATEST_MANIFEST_URL.to_string(), false)
}

pub(crate) fn url_asset_extension(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    if lower.ends_with(".appimage") {
        ".AppImage"
    } else if lower.ends_with(".tar.gz") {
        ".tar.gz"
    } else if lower.ends_with(".zip") {
        ".zip"
    } else if lower.ends_with(".exe") {
        ".exe"
    } else {
        ".bin"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prerelease() {
        assert!(is_newer_version("1.0.0", "1.0.1"));
        assert!(is_newer_version("v1.0.0", "v1.1.0"));
        assert!(is_newer_version("1.0.0-rc.1", "1.0.0"));
        assert!(!is_newer_version("1.0.0", "1.0.0"));
        assert!(!is_newer_version("1.2.0", "1.1.9"));
        assert!(!is_newer_version("1.0.0", "not-a-semver"));
    }

    #[test]
    fn download_url_allowlist_blocks_http_and_untrusted_hosts() {
        assert!(is_allowed_initial_download_url(
            "https://github.com/zonprox/zaly/releases/download/v2.0.0/zaly.AppImage"
        ));
        // Shared GitHub CDN hosts must NOT be accepted as initial manifest URLs,
        // only on redirect hops after starting at github.com/zonprox/zaly/releases/download/.
        assert!(!is_allowed_initial_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/foo"
        ));
        assert!(is_allowed_download_redirect_url(
            "https://objects.githubusercontent.com/github-production-release-asset/foo"
        ));
        assert!(!is_allowed_initial_download_url(
            "https://github.com/zonprox/zaly/releases/latest/download/zaly.AppImage"
        ));
        assert!(!is_allowed_download_url(
            "http://github.com/zonprox/zaly/releases/download/v2.0.0/zaly.AppImage"
        ));
        assert!(!is_allowed_download_url(
            "https://github.com/evil-user/zaly/releases/download/v2.0.0/zaly.AppImage"
        ));
        assert!(!is_allowed_download_url(
            "https://example.com/zaly.AppImage"
        ));
        assert!(!is_allowed_download_redirect_url(
            "https://evil.example/zaly.AppImage"
        ));
    }

    #[test]
    fn release_url_allowlist_blocks_phishing_and_http() {
        assert!(is_allowed_release_url(
            "https://github.com/zonprox/zaly/releases"
        ));
        assert!(is_allowed_release_url(
            "https://github.com/zonprox/zaly/releases/tag/v1.0.2"
        ));
        assert!(!is_allowed_release_url(
            "http://github.com/zonprox/zaly/releases/tag/v1.0.2"
        ));
        assert!(!is_allowed_release_url(
            "https://github.com/evil-user/zaly/releases/tag/v1.0.2"
        ));
        assert!(!is_allowed_release_url(
            "https://github.com/zonprox/zaly/releases/../../evil/repo/releases/tag/v1.0.2"
        ));
        assert!(!is_allowed_release_url("https://evil.example/phish"));
    }

    #[test]
    fn metadata_url_allowlist_covers_manifest_api_and_blocks_traversal() {
        assert!(is_allowed_metadata_url(LATEST_MANIFEST_URL));
        assert!(is_allowed_metadata_url(LATEST_API_URL));
        assert!(is_allowed_metadata_url(
            "https://objects.githubusercontent.com/github-production-release-asset/latest.json"
        ));
        assert!(!is_allowed_metadata_url(
            "http://api.github.com/repos/zonprox/zaly/releases/latest"
        ));
        assert!(!is_allowed_metadata_url(
            "https://api.github.com/repos/evil/zaly/releases/latest"
        ));
        assert!(!is_allowed_metadata_url(
            "https://api.github.com/repos/zonprox/zaly/releases/../../evil/zaly/releases/latest"
        ));
        assert!(!is_allowed_metadata_url("https://evil.example/latest.json"));
    }

    #[test]
    fn manifest_parses_platform_and_rejects_bad_url() {
        let ok_json = r###"{
            "version": "v2.1.0",
            "notes": "## Highlights\n- Faster sync\n- Better call audio",
            "pub_date": "2026-12-09T12:00:00Z",
            "platforms": {
                "linux-x86_64-appimage": {
                    "url": "https://github.com/zonprox/zaly/releases/download/v2.1.0/Zaly-2.1.0-x86_64.AppImage",
                    "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "sig": "AAAA",
                    "size": 25000000
                }
            }
        }"###;
        let rel = parse_manifest(ok_json, "linux-x86_64-appimage").unwrap();
        assert_eq!(rel.version, "2.1.0");
        assert!(rel.asset_url.is_some());
        assert_eq!(rel.size_bytes, Some(25_000_000));
        assert!(rel.notes.contains("Faster sync"));

        let missing_plat = parse_manifest(ok_json, "windows-x86_64-zip").unwrap();
        assert!(missing_plat.asset_url.is_none());
        assert_eq!(
            missing_plat.release_url,
            "https://github.com/zonprox/zaly/releases/tag/v2.1.0"
        );

        let bad_rel_url_json = r#"{
            "version": "2.1.0",
            "release_url": "https://evil.example/fake-release",
            "platforms": {}
        }"#;
        let sanitized = parse_manifest(bad_rel_url_json, "linux-x86_64-appimage").unwrap();
        assert_eq!(
            sanitized.release_url,
            "https://github.com/zonprox/zaly/releases/tag/v2.1.0"
        );

        let bad_json = r#"{
            "version": "2.1.0",
            "platforms": {
                "linux-x86_64-appimage": {
                    "url": "https://evil.example/zaly.AppImage"
                }
            }
        }"#;
        assert!(parse_manifest(bad_json, "linux-x86_64-appimage").is_err());
    }

    #[test]
    fn effective_manifest_url_rejects_localhost_prefix_spoofing() {
        assert_eq!(
            effective_manifest_url(Some("http://localhost.evil.example/latest.json")),
            (LATEST_MANIFEST_URL.to_string(), false)
        );
        assert_eq!(
            effective_manifest_url(Some("http://127.0.0.1.evil.example/latest.json")),
            (LATEST_MANIFEST_URL.to_string(), false)
        );
        assert_eq!(
            effective_manifest_url(Some("http://evil.example/latest.json")),
            (LATEST_MANIFEST_URL.to_string(), false)
        );
        assert_eq!(
            effective_manifest_url(Some("http://localhost:8080/latest.json")),
            ("http://localhost:8080/latest.json".to_string(), true)
        );
        assert_eq!(
            effective_manifest_url(Some("http://127.0.0.1:9000/latest.json")),
            ("http://127.0.0.1:9000/latest.json".to_string(), true)
        );
        assert_eq!(
            effective_manifest_url(Some("https://releases.example.com/latest.json")),
            ("https://releases.example.com/latest.json".to_string(), true)
        );
    }
}
