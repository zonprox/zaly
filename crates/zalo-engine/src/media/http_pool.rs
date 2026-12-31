//! Pooled, redirect-hardened `reqwest::Client` instances and public-IP SSRF guards for `zalo-engine`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use std::time::Duration;

use super::{is_zalo_cookie_host, photo_host_allowed};

pub(crate) const MAX_MEDIA_REDIRECTS: usize = 5;

/// Evaluate whether a redirect from `initiating` to `target` is permitted for media fetches.
///
/// - Targets must not carry userinfo (`@`), and must use HTTPS on default port `443`.
/// - Hosts in [`photo_host_allowed`] are always permitted.
/// - Redirects originating from official Zalo cookie hosts (`is_zalo_cookie_host`) may follow
///   HTTPS redirects to public FQDNs on port `443`, while strictly blocking raw IP literals,
///   `localhost`/`.localhost`, `.local`/`.internal`/`.home.arpa`, single-label hosts, and non-443 ports.
/// - Third-party origins remain strictly bounded to [`photo_host_allowed`].
pub(crate) fn media_redirect_allowed(initiating: &url::Url, target: &url::Url) -> bool {
    if !target.username().is_empty() || target.password().is_some() {
        return false;
    }
    if target.scheme() != "https" || !target.port().is_none_or(|p| p == 443) {
        return false;
    }
    let Some(target_host) = target.host_str() else {
        return false;
    };
    if photo_host_allowed(target_host) {
        return true;
    }
    if initiating.host_str().is_some_and(is_zalo_cookie_host) {
        let trimmed = target_host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim_end_matches('.');
        if trimmed.parse::<IpAddr>().is_ok() {
            return false;
        }
        return is_public_url_host_syntax(target);
    }
    false
}

/// Instance-owned lazy pool of reusable `reqwest::Client` instances (zero global statics).
#[derive(Default)]
pub(crate) struct MediaHttpPool {
    media_download: Mutex<Option<reqwest::Client>>,
    sticker_download: Mutex<Option<reqwest::Client>>,
    media_upload: Mutex<Option<reqwest::Client>>,
    public_og: Mutex<Option<reqwest::Client>>,
    zinstant: Mutex<Option<reqwest::Client>>,
}

impl MediaHttpPool {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Reusable HTTPS-only media client with `Policy::none()` so callers validate every
    /// redirect hop and re-evaluate per-hop `Cookie`/`Referer` scoping explicitly.
    pub(crate) fn media_download(&self) -> Result<reqwest::Client, String> {
        let mut slot = self
            .media_download
            .lock()
            .map_err(|_| "media_download client lock poisoned".to_string())?;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        zalo_protocol::ensure_tls_provider();
        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(16)
            .pool_idle_timeout(Duration::from_secs(30))
            .cookie_store(false)
            .redirect(reqwest::redirect::Policy::none());
        let client = zalo_protocol::proxy::apply_proxy(builder)
            .map_err(|e| format!("failed to configure proxy on media download client: {e}"))?
            .build()
            .map_err(|e| format!("failed to build media download client: {e}"))?;
        *slot = Some(client.clone());
        Ok(client)
    }

    /// Reusable HTTPS-only sticker CDN client with bounded connect/request timeouts and
    /// `Policy::none()` so callers enforce bounded per-hop redirect validation.
    pub(crate) fn sticker_download(&self) -> Result<reqwest::Client, String> {
        let mut slot = self
            .sticker_download
            .lock()
            .map_err(|_| "sticker_download client lock poisoned".to_string())?;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        zalo_protocol::ensure_tls_provider();
        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(12))
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Duration::from_secs(30))
            .cookie_store(false)
            .redirect(reqwest::redirect::Policy::none());
        let client = zalo_protocol::proxy::apply_proxy(builder)
            .map_err(|e| format!("failed to configure proxy on sticker download client: {e}"))?
            .build()
            .map_err(|e| format!("failed to build sticker download client: {e}"))?;
        *slot = Some(client.clone());
        Ok(client)
    }

    /// Reusable HTTP client for chunked file uploads (no auto-redirects, generous timeout).
    pub(crate) fn media_upload(&self) -> Result<reqwest::Client, String> {
        let mut slot = self
            .media_upload
            .lock()
            .map_err(|_| "media_upload client lock poisoned".to_string())?;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        zalo_protocol::ensure_tls_provider();
        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(120))
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none());
        let client = zalo_protocol::proxy::apply_proxy(builder)
            .map_err(|e| format!("failed to configure proxy on media upload client: {e}"))?
            .build()
            .map_err(|e| format!("failed to build media upload client: {e}"))?;
        *slot = Some(client.clone());
        Ok(client)
    }

    /// Reusable HTTP client for public OpenGraph link previews (no auto-redirects so callers
    /// validate every redirect hop's DNS resolution against private/internal IP ranges).
    pub(crate) fn public_og(&self) -> Result<reqwest::Client, String> {
        let mut slot = self
            .public_og
            .lock()
            .map_err(|_| "public_og client lock poisoned".to_string())?;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        zalo_protocol::ensure_tls_provider();
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(6))
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("failed to build public OG client: {e}"))?;
        *slot = Some(client.clone());
        Ok(client)
    }

    /// Reusable cookieless HTTP client for ZInstant templates enforcing strict Zalo HTTPS domains
    /// across redirects (`zalo_https_redirect_policy`).
    pub(crate) fn zinstant(&self) -> Result<reqwest::Client, String> {
        let mut slot = self
            .zinstant
            .lock()
            .map_err(|_| "zinstant client lock poisoned".to_string())?;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        zalo_protocol::ensure_tls_provider();
        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(8))
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Duration::from_secs(30))
            .cookie_store(false)
            .redirect(zalo_protocol::http::endpoints::zalo_https_redirect_policy());
        let client = zalo_protocol::proxy::apply_proxy(builder)
            .map_err(|e| format!("failed to configure proxy on zinstant client: {e}"))?
            .build()
            .map_err(|e| format!("failed to build zinstant client: {e}"))?;
        *slot = Some(client.clone());
        Ok(client)
    }
}

/// Return `true` only when `ip` is globally routable on the public internet (rejects loopback,
/// RFC1918, CGNAT 100.64/10, link-local 169.254/16, multicast, broadcast, unspecified, IPv6 ULA,
/// IPv6 link-local, documentation, benchmarking, and IPv4-mapped IPv6 equivalents).
pub(crate) fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ipv4(v4);
            }
            is_public_ipv6(v6)
        }
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    if ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
    {
        return false;
    }
    // 0.0.0.0/8 ("this network")
    if a == 0 {
        return false;
    }
    // 100.64.0.0/10 (Carrier-Grade NAT / Tailscale)
    if a == 100 && (64..=127).contains(&b) {
        return false;
    }
    // 192.0.0.0/24 (IETF protocol assignments) & 192.0.2.0/24
    if a == 192 && b == 0 && (c == 0 || c == 2) {
        return false;
    }
    // 198.18.0.0/15 (benchmarking)
    if a == 198 && (b == 18 || b == 19) {
        return false;
    }
    // 240.0.0.0/4 (reserved)
    if a >= 240 {
        return false;
    }
    true
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return false;
    }
    let seg0 = ip.segments()[0];
    // fc00::/7 (Unique Local Addresses)
    if (seg0 & 0xfe00) == 0xfc00 {
        return false;
    }
    // fe80::/10 (Link-local) & fec0::/10 (deprecated site-local)
    if (seg0 & 0xffc0) == 0xfe80 || (seg0 & 0xffc0) == 0xfec0 {
        return false;
    }
    // 2001:db8::/32 (documentation)
    if seg0 == 0x2001 && ip.segments()[1] == 0x0db8 {
        return false;
    }
    true
}

/// Static host-string screen for public HTTP(S) URLs (strips IPv6 brackets and rejects localhost/
/// private literals before DNS resolution).
pub(crate) fn is_public_url_host_syntax(url: &url::Url) -> bool {
    let Some(host_raw) = url.host_str() else {
        return false;
    };
    let host = host_raw
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host.ends_with(".home.arpa")
    {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_public_ip(ip);
    }
    // Reject single-label hostnames (e.g., intranet service names)
    host.contains('.')
}

/// Resolve `url`'s host via DNS and verify EVERY returned IP address is globally routable.
pub(crate) async fn verify_public_dns(url: &url::Url) -> bool {
    if !is_public_url_host_syntax(url) {
        return false;
    }
    let Some(host_raw) = url.host_str() else {
        return false;
    };
    let host = host_raw.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_public_ip(ip);
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let Ok(addrs) = tokio::net::lookup_host((host, port)).await else {
        return false;
    };
    let mut found = false;
    for addr in addrs {
        found = true;
        if !is_public_ip(addr.ip()) {
            return false;
        }
    }
    found
}
