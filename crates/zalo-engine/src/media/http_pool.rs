//! Pooled, redirect-hardened `reqwest::Client` instances and public-IP SSRF guards for `zalo-engine`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use std::time::Duration;

use super::photo_host_allowed;

const MAX_MEDIA_REDIRECTS: usize = 5;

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

    /// Reusable HTTPS-only media client whose redirect policy enforces `https://` + `photo_host_allowed`
    /// across every hop (blocks HTTPS downgrade and SSRF redirect hops).
    pub(crate) fn media_download(&self) -> Result<reqwest::Client, String> {
        let mut slot = self
            .media_download
            .lock()
            .map_err(|_| "media_download client lock poisoned".to_string())?;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        zalo_protocol::ensure_tls_provider();
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_MEDIA_REDIRECTS {
                return attempt.error("too many redirects");
            }
            let u = attempt.url();
            if u.scheme() == "https" && u.host_str().is_some_and(photo_host_allowed) {
                attempt.follow()
            } else {
                attempt.error("redirect target blocked by HTTPS / media host allowlist")
            }
        });
        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Duration::from_secs(30))
            .redirect(policy);
        let client = zalo_protocol::proxy::apply_proxy(builder)
            .map_err(|e| format!("failed to configure proxy on media download client: {e}"))?
            .build()
            .map_err(|e| format!("failed to build media download client: {e}"))?;
        *slot = Some(client.clone());
        Ok(client)
    }

    /// Reusable HTTPS-only sticker CDN client with bounded connect/request timeouts so
    /// unresponsive Zalo CDN edge IPs fail fast and can be retried cleanly.
    pub(crate) fn sticker_download(&self) -> Result<reqwest::Client, String> {
        let mut slot = self
            .sticker_download
            .lock()
            .map_err(|_| "sticker_download client lock poisoned".to_string())?;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        zalo_protocol::ensure_tls_provider();
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_MEDIA_REDIRECTS {
                return attempt.error("too many redirects");
            }
            let u = attempt.url();
            if u.scheme() == "https" && u.host_str().is_some_and(photo_host_allowed) {
                attempt.follow()
            } else {
                attempt.error("sticker redirect target blocked by HTTPS / media host allowlist")
            }
        });
        let builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(6))
            .timeout(Duration::from_secs(12))
            .pool_max_idle_per_host(2)
            .pool_idle_timeout(Duration::from_secs(30))
            .redirect(policy);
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
