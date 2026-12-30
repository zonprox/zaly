//! Automatic OS and environment proxy discovery for HTTP and WebSocket connections.
//!
//! Precedence order:
//! 1. `ZALO_LAB_PROXY` (explicit developer/testing override)
//! 2. Standard environment variables (`HTTPS_PROXY`, `ALL_PROXY`, `HTTP_PROXY`, honoring `NO_PROXY`)
//! 3. OS system proxy settings (Linux GNOME `gsettings` / KDE `kreadconfig`, macOS `scutil --proxy`,
//!    Windows Internet Settings registry) — complementing `reqwest`'s native `system-proxy` support.

use std::sync::OnceLock;
use std::time::Duration;

use base64::Engine as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::Url;
use zalo_domain::config::ZaloCoreConfig;

use crate::error::{Result, ZaloApiError};

const MAX_CONNECT_HEADER_BYTES: usize = 8 * 1024;
const MAX_CONNECT_HEADER_LINES: usize = 64;

/// Supported upstream proxy schemes for HTTP `CONNECT` and SOCKS5 tunneling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProxyScheme {
    Http,
    Socks5,
}

/// Parsed upstream proxy endpoint with optional credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxySpec {
    pub scheme: ProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub raw_url: String,
}

/// Snapshot of system-discovered proxy settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SystemProxyConfig {
    https_proxy: Option<String>,
    http_proxy: Option<String>,
    socks_proxy: Option<String>,
    no_proxy: Vec<String>,
}

/// Parse a proxy URL string (`http://`, `https://`, `socks5://`, `socks5h://`) into a [`ProxySpec`].
pub fn parse_proxy_spec(raw: &str) -> Option<ProxySpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return None;
    }
    let normalized = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = Url::parse(&normalized).ok()?;
    let scheme = match parsed.scheme().to_ascii_lowercase().as_str() {
        "http" | "https" => ProxyScheme::Http,
        "socks5" | "socks5h" | "socks" => ProxyScheme::Socks5,
        _ => return None,
    };
    let host = parsed.host_str()?.trim().to_string();
    if host.is_empty() || host.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let port = parsed.port().unwrap_or(match scheme {
        ProxyScheme::Http => {
            if parsed.scheme().eq_ignore_ascii_case("https") {
                443
            } else {
                8080
            }
        }
        ProxyScheme::Socks5 => 1080,
    });
    if port == 0 {
        return None;
    }
    let username = if parsed.username().is_empty() {
        None
    } else {
        Some(percent_decode(parsed.username()))
    };
    let password = parsed.password().map(percent_decode);
    Some(ProxySpec {
        scheme,
        host,
        port,
        username,
        password,
        raw_url: normalized,
    })
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn env_non_empty(keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| std::env::var(k).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn is_loopback_host(host: &str) -> bool {
    let h = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    h == "localhost" || h == "127.0.0.1" || h == "::1" || h.starts_with("127.")
}

/// Evaluate `NO_PROXY` / OS exception rules against `host` and optional `port`.
pub fn host_matches_no_proxy(host: &str, port: Option<u16>, rules: &[String]) -> bool {
    let h = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if h.is_empty() {
        return true;
    }
    for raw_rule in rules {
        for token in raw_rule.split([',', ';']) {
            let entry = token.trim().to_ascii_lowercase();
            if entry.is_empty() {
                continue;
            }
            if entry == "*" || entry == "<local>" && !h.contains('.') {
                return true;
            }
            let (pattern_host, pattern_port) = match entry.rsplit_once(':') {
                Some((ph, pp)) if !ph.contains(':') && pp.chars().all(|c| c.is_ascii_digit()) => {
                    (ph, pp.parse::<u16>().ok())
                }
                _ => (entry.as_str(), None),
            };
            if let (Some(pp), Some(tp)) = (pattern_port, port)
                && pp != tp
            {
                continue;
            }
            let pat = pattern_host.trim_start_matches('*').trim_start_matches('.');
            if pat.is_empty() {
                continue;
            }
            if h == pat || h.ends_with(&format!(".{pat}")) {
                return true;
            }
        }
    }
    false
}

fn env_no_proxy_rules() -> Vec<String> {
    env_non_empty(&["NO_PROXY", "no_proxy"])
        .map(|v| vec![v])
        .unwrap_or_default()
}

fn cached_system_proxy() -> &'static SystemProxyConfig {
    static CACHE: OnceLock<SystemProxyConfig> = OnceLock::new();
    CACHE.get_or_init(detect_os_proxy)
}

#[cfg(target_os = "linux")]
fn detect_os_proxy() -> SystemProxyConfig {
    if let Some(cfg) = detect_gnome_gsettings_proxy() {
        return cfg;
    }
    detect_kde_proxy().unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn run_cmd_trimmed(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

#[cfg(target_os = "linux")]
fn gsettings_unquote(raw: &str) -> String {
    raw.trim()
        .trim_matches('\'')
        .trim_matches('"')
        .trim()
        .to_string()
}

#[cfg(target_os = "linux")]
fn detect_gnome_gsettings_proxy() -> Option<SystemProxyConfig> {
    let mode = gsettings_unquote(&run_cmd_trimmed(
        "gsettings",
        &["get", "org.gnome.system.proxy", "mode"],
    )?);
    if mode != "manual" {
        return None;
    }
    let mut cfg = SystemProxyConfig::default();
    let read_pair = |schema: &str, scheme: &str| -> Option<String> {
        let host = gsettings_unquote(&run_cmd_trimmed("gsettings", &["get", schema, "host"])?);
        let port = run_cmd_trimmed("gsettings", &["get", schema, "port"])?
            .trim()
            .parse::<u16>()
            .ok()?;
        if host.is_empty() || port == 0 {
            return None;
        }
        Some(format!("{scheme}://{host}:{port}"))
    };
    cfg.https_proxy = read_pair("org.gnome.system.proxy.https", "http");
    cfg.http_proxy = read_pair("org.gnome.system.proxy.http", "http");
    cfg.socks_proxy = read_pair("org.gnome.system.proxy.socks", "socks5h");
    if let Some(ignore) = run_cmd_trimmed(
        "gsettings",
        &["get", "org.gnome.system.proxy", "ignore-hosts"],
    ) {
        for part in ignore
            .trim_start_matches('[')
            .trim_end_matches(']')
            .split(',')
        {
            let clean = gsettings_unquote(part);
            if !clean.is_empty() {
                cfg.no_proxy.push(clean);
            }
        }
    }
    if cfg.https_proxy.is_some() || cfg.http_proxy.is_some() || cfg.socks_proxy.is_some() {
        Some(cfg)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn detect_kde_proxy() -> Option<SystemProxyConfig> {
    let bin = ["kreadconfig6", "kreadconfig5"]
        .into_iter()
        .find(|b| run_cmd_trimmed(b, &["--version"]).is_some())?;
    let ptype = run_cmd_trimmed(
        bin,
        &[
            "--file",
            "kioslaverc",
            "--group",
            "Proxy Settings",
            "--key",
            "ProxyType",
        ],
    )?;
    if ptype.trim() != "1" {
        return None;
    }
    let read_key = |k: &str| -> Option<String> {
        let v = run_cmd_trimmed(
            bin,
            &[
                "--file",
                "kioslaverc",
                "--group",
                "Proxy Settings",
                "--key",
                k,
            ],
        )?;
        let cleaned = v.trim().replace(' ', ":");
        if cleaned.is_empty() {
            None
        } else {
            Some(cleaned)
        }
    };
    let mut cfg = SystemProxyConfig {
        https_proxy: read_key("httpsProxy"),
        http_proxy: read_key("httpProxy"),
        socks_proxy: read_key("socksProxy"),
        no_proxy: Vec::new(),
    };
    if let Some(np) = read_key("NoProxyFor") {
        cfg.no_proxy.push(np);
    }
    if cfg.https_proxy.is_some() || cfg.http_proxy.is_some() || cfg.socks_proxy.is_some() {
        Some(cfg)
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn detect_os_proxy() -> SystemProxyConfig {
    let Ok(out) = std::process::Command::new("scutil")
        .arg("--proxy")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return SystemProxyConfig::default();
    };
    if !out.status.success() {
        return SystemProxyConfig::default();
    }
    parse_scutil_proxy(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(any(target_os = "macos", test))]
fn parse_scutil_proxy(stdout: &str) -> SystemProxyConfig {
    let mut kv = std::collections::HashMap::<String, String>::new();
    let mut no_proxy = Vec::new();
    let mut in_exceptions = false;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("ExceptionsList") {
            in_exceptions = true;
            continue;
        }
        if in_exceptions {
            if trimmed == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, val)) = trimmed.split_once(':') {
                let item = val.trim();
                if !item.is_empty() {
                    no_proxy.push(item.to_string());
                }
            }
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            kv.insert(k.trim().to_string(), v.trim().to_string());
        }
    }
    let build = |en: &str, host: &str, port: &str, scheme: &str| -> Option<String> {
        if kv.get(en).map(String::as_str) != Some("1") {
            return None;
        }
        let h = kv.get(host)?.trim();
        let p = kv.get(port)?.trim();
        if h.is_empty() || p.is_empty() || p == "0" {
            return None;
        }
        Some(format!("{scheme}://{h}:{p}"))
    };
    SystemProxyConfig {
        https_proxy: build("HTTPSEnable", "HTTPSProxy", "HTTPSPort", "http"),
        http_proxy: build("HTTPEnable", "HTTPProxy", "HTTPPort", "http"),
        socks_proxy: build("SOCKSEnable", "SOCKSProxy", "SOCKSPort", "socks5h"),
        no_proxy,
    }
}

#[cfg(target_os = "windows")]
fn detect_os_proxy() -> SystemProxyConfig {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(out) = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return SystemProxyConfig::default();
    };
    if !out.status.success() {
        return SystemProxyConfig::default();
    }
    parse_windows_reg_proxy(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(any(target_os = "windows", test))]
fn parse_windows_reg_proxy(stdout: &str) -> SystemProxyConfig {
    let mut enabled = false;
    let mut server = String::new();
    let mut override_list = String::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("ProxyEnable") {
            if let Some(val) = rest.split_whitespace().last() {
                enabled = val == "0x1" || val == "1";
            }
        } else if let Some(rest) = trimmed.strip_prefix("ProxyServer") {
            if let Some(idx) = rest.find("REG_SZ") {
                server = rest[idx + 6..].trim().to_string();
            }
        } else if let Some(rest) = trimmed.strip_prefix("ProxyOverride")
            && let Some(idx) = rest.find("REG_SZ")
        {
            override_list = rest[idx + 6..].trim().to_string();
        }
    }
    if !enabled || server.is_empty() {
        return SystemProxyConfig::default();
    }
    let mut cfg = SystemProxyConfig::default();
    if !override_list.is_empty() {
        cfg.no_proxy.push(override_list);
    }
    if server.contains('=') {
        for part in server.split(';') {
            let Some((k, v)) = part.split_once('=') else {
                continue;
            };
            let v = v.trim();
            if v.is_empty() {
                continue;
            }
            match k.trim().to_ascii_lowercase().as_str() {
                "https" => cfg.https_proxy = Some(format!("http://{v}")),
                "http" => cfg.http_proxy = Some(format!("http://{v}")),
                "socks" => cfg.socks_proxy = Some(format!("socks5h://{v}")),
                _ => {}
            }
        }
    } else {
        cfg.https_proxy = Some(format!("http://{server}"));
        cfg.http_proxy = Some(format!("http://{server}"));
    }
    cfg
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn detect_os_proxy() -> SystemProxyConfig {
    SystemProxyConfig::default()
}

/// Resolve the active proxy (if any) for `target` URL across `ZALO_LAB_PROXY`, env vars, and OS proxy.
pub fn resolve_proxy_for_url(target: &Url) -> Option<ProxySpec> {
    let host = target.host_str().unwrap_or("");
    let port = target.port_or_known_default();

    // 1. Explicit developer/testing proxy (`ZALO_LAB_PROXY`) always takes precedence for non-loopback targets.
    if let Some(lab) = ZaloCoreConfig::from_env().lab_proxy
        && !is_loopback_host(host)
    {
        return parse_proxy_spec(&lab);
    }

    if is_loopback_host(host) {
        return None;
    }

    let is_secure = matches!(target.scheme(), "https" | "wss");

    // 2. Standard environment variables (`HTTPS_PROXY` / `ALL_PROXY` / `HTTP_PROXY` + `NO_PROXY`).
    let env_np = env_no_proxy_rules();
    let env_proxy = if is_secure {
        env_non_empty(&[
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
            "HTTP_PROXY",
            "http_proxy",
        ])
    } else {
        env_non_empty(&["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"])
    };
    if let Some(raw) = env_proxy {
        if host_matches_no_proxy(host, port, &env_np) {
            return None;
        }
        return parse_proxy_spec(&raw);
    }

    // 3. OS-configured system proxy.
    let sys = cached_system_proxy();
    if host_matches_no_proxy(host, port, &sys.no_proxy) {
        return None;
    }
    let sys_raw = if is_secure {
        sys.https_proxy
            .as_deref()
            .or(sys.socks_proxy.as_deref())
            .or(sys.http_proxy.as_deref())
    } else {
        sys.http_proxy.as_deref().or(sys.socks_proxy.as_deref())
    };
    sys_raw.and_then(parse_proxy_spec)
}

/// Configure a `reqwest::ClientBuilder` to honor `ZALO_LAB_PROXY`, standard env vars, and OS proxies
/// (including Linux GNOME/KDE proxies not read natively by `hyper-util`).
pub fn apply_proxy(mut builder: reqwest::ClientBuilder) -> Result<reqwest::ClientBuilder> {
    if let Some(lab) = ZaloCoreConfig::from_env().lab_proxy {
        let proxy = reqwest::Proxy::all(&lab)
            .map_err(|e| ZaloApiError::Message(format!("invalid ZALO_LAB_PROXY: {e}")))?;
        return Ok(builder.proxy(proxy));
    }

    // On Linux, `reqwest`'s `system-proxy` only reads env vars; attach GNOME/KDE OS proxy if set
    // and no explicit env proxy overrides it.
    let has_env_proxy = env_non_empty(&[
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ])
    .is_some();
    if !has_env_proxy {
        let sys = cached_system_proxy();
        if sys.https_proxy.is_some() || sys.http_proxy.is_some() || sys.socks_proxy.is_some() {
            let sys_clone = sys.clone();
            builder = builder.proxy(reqwest::Proxy::custom(move |url| {
                let host = url.host_str().unwrap_or("");
                if is_loopback_host(host)
                    || host_matches_no_proxy(host, url.port_or_known_default(), &sys_clone.no_proxy)
                {
                    return None;
                }
                let raw = if url.scheme() == "https" {
                    sys_clone
                        .https_proxy
                        .as_deref()
                        .or(sys_clone.socks_proxy.as_deref())
                        .or(sys_clone.http_proxy.as_deref())
                } else {
                    sys_clone
                        .http_proxy
                        .as_deref()
                        .or(sys_clone.socks_proxy.as_deref())
                }?;
                Url::parse(raw).ok()
            }));
        }
    }

    Ok(builder)
}

/// Open a `TcpStream` to `target`, automatically tunneling through HTTP `CONNECT` or SOCKS5
/// whenever a lab, environment, or OS system proxy applies.
pub async fn connect_tcp_for_url(target: &Url, timeout: Duration) -> Result<TcpStream> {
    let target_host = target
        .host_str()
        .ok_or_else(|| ZaloApiError::Message("ws connect: missing host".into()))?;
    let target_port = target
        .port_or_known_default()
        .ok_or_else(|| ZaloApiError::Message("ws connect: missing port".into()))?;

    let Some(proxy) = resolve_proxy_for_url(target) else {
        return tokio::time::timeout(timeout, TcpStream::connect((target_host, target_port)))
            .await
            .map_err(|_| ZaloApiError::Message("tcp connect timeout".into()))?
            .map_err(|e| ZaloApiError::Message(format!("tcp connect: {e}")));
    };

    tokio::time::timeout(
        timeout,
        open_proxied_tunnel(&proxy, target_host, target_port),
    )
    .await
    .map_err(|_| ZaloApiError::Message("proxy tunnel connect timeout".into()))?
}

async fn open_proxied_tunnel(
    proxy: &ProxySpec,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream> {
    if target_host.is_empty()
        || target_host
            .bytes()
            .any(|b| b.is_ascii_control() || b == b' ')
    {
        return Err(ZaloApiError::Message(
            "proxy tunnel: invalid target host".into(),
        ));
    }
    let stream = TcpStream::connect((proxy.host.as_str(), proxy.port))
        .await
        .map_err(|e| ZaloApiError::Message(format!("proxy tcp connect: {e}")))?;
    match proxy.scheme {
        ProxyScheme::Http => http_connect_tunnel(stream, proxy, target_host, target_port).await,
        ProxyScheme::Socks5 => socks5_tunnel(stream, proxy, target_host, target_port).await,
    }
}

async fn http_connect_tunnel(
    mut stream: TcpStream,
    proxy: &ProxySpec,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream> {
    let authority = if target_host.contains(':') && !target_host.starts_with('[') {
        format!("[{target_host}]:{target_port}")
    } else {
        format!("{target_host}:{target_port}")
    };
    let mut req = format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nProxy-Connection: keep-alive\r\n"
    );
    if let Some(ref user) = proxy.username {
        let pass = proxy.password.as_deref().unwrap_or("");
        if user.contains(':')
            || user.bytes().any(|b| b.is_ascii_control())
            || pass.bytes().any(|b| b.is_ascii_control())
        {
            return Err(ZaloApiError::Message(
                "proxy CONNECT: invalid basic auth credentials".into(),
            ));
        }
        let creds = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
        req.push_str(&format!("Proxy-Authorization: Basic {creds}\r\n"));
    }
    req.push_str("\r\n");

    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| ZaloApiError::Message(format!("proxy CONNECT write: {e}")))?;

    // Read response headers directly from `stream` one byte at a time so we enforce a strict
    // upper memory bound without `BufReader` prefetching (and dropping) subsequent TLS bytes.
    let mut header_buf = Vec::with_capacity(256);
    let mut line_count = 0usize;
    let mut byte = [0u8; 1];
    loop {
        let n = stream
            .read(&mut byte)
            .await
            .map_err(|e| ZaloApiError::Message(format!("proxy CONNECT read header: {e}")))?;
        if n == 0 {
            return Err(ZaloApiError::Message(
                "proxy CONNECT: unexpected EOF before header terminator".into(),
            ));
        }
        if header_buf.len() >= MAX_CONNECT_HEADER_BYTES {
            return Err(ZaloApiError::Message(
                "proxy CONNECT response headers exceed limit".into(),
            ));
        }
        header_buf.push(byte[0]);
        if byte[0] == b'\n' {
            line_count += 1;
            if line_count > MAX_CONNECT_HEADER_LINES + 2 {
                return Err(ZaloApiError::Message(
                    "proxy CONNECT response exceeded header line limit".into(),
                ));
            }
            if header_buf.ends_with(b"\r\n\r\n") || header_buf.ends_with(b"\n\n") {
                break;
            }
        }
    }

    let status_end = header_buf
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(header_buf.len());
    let status_line = std::str::from_utf8(&header_buf[..status_end])
        .map_err(|_| ZaloApiError::Message("proxy CONNECT: non-UTF-8 status line".into()))?;
    let mut status_parts = status_line.split_whitespace();
    let http_ver = status_parts.next().unwrap_or("");
    let status_code = status_parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    if !http_ver.starts_with("HTTP/1.") || status_code != 200 {
        return Err(ZaloApiError::Message(format!(
            "proxy CONNECT rejected with HTTP {status_code}"
        )));
    }
    Ok(stream)
}

async fn socks5_tunnel(
    mut stream: TcpStream,
    proxy: &ProxySpec,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream> {
    let has_auth = proxy.username.is_some();
    if has_auth {
        stream.write_all(&[0x05, 0x02, 0x00, 0x02]).await
    } else {
        stream.write_all(&[0x05, 0x01, 0x00]).await
    }
    .map_err(|e| ZaloApiError::Message(format!("socks5 greeting write: {e}")))?;

    let mut method_resp = [0u8; 2];
    stream
        .read_exact(&mut method_resp)
        .await
        .map_err(|e| ZaloApiError::Message(format!("socks5 greeting read: {e}")))?;
    if method_resp[0] != 0x05 {
        return Err(ZaloApiError::Message("socks5: invalid version".into()));
    }
    match method_resp[1] {
        0x00 => {}
        0x02 => {
            let user = proxy.username.as_deref().unwrap_or("").as_bytes();
            let pass = proxy.password.as_deref().unwrap_or("").as_bytes();
            if user.len() > 255 || pass.len() > 255 {
                return Err(ZaloApiError::Message(
                    "socks5: credentials exceed 255 bytes".into(),
                ));
            }
            let mut auth_buf = Vec::with_capacity(3 + user.len() + pass.len());
            auth_buf.push(0x01);
            auth_buf.push(user.len() as u8);
            auth_buf.extend_from_slice(user);
            auth_buf.push(pass.len() as u8);
            auth_buf.extend_from_slice(pass);
            stream
                .write_all(&auth_buf)
                .await
                .map_err(|e| ZaloApiError::Message(format!("socks5 auth write: {e}")))?;
            let mut auth_resp = [0u8; 2];
            stream
                .read_exact(&mut auth_resp)
                .await
                .map_err(|e| ZaloApiError::Message(format!("socks5 auth read: {e}")))?;
            if auth_resp[0] != 0x01 || auth_resp[1] != 0x00 {
                return Err(ZaloApiError::Message(
                    "socks5: authentication failed".into(),
                ));
            }
        }
        _ => {
            return Err(ZaloApiError::Message(
                "socks5: no acceptable auth method".into(),
            ));
        }
    }

    let clean_host = target_host.trim_start_matches('[').trim_end_matches(']');
    let mut req = Vec::with_capacity(7 + clean_host.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00]);
    if let Ok(ip) = clean_host.parse::<std::net::IpAddr>() {
        match ip {
            std::net::IpAddr::V4(v4) => {
                req.push(0x01);
                req.extend_from_slice(&v4.octets());
            }
            std::net::IpAddr::V6(v6) => {
                req.push(0x04);
                req.extend_from_slice(&v6.octets());
            }
        }
    } else {
        let host_bytes = clean_host.as_bytes();
        if host_bytes.is_empty() || host_bytes.len() > 255 {
            return Err(ZaloApiError::Message(
                "socks5: target domain length invalid".into(),
            ));
        }
        req.push(0x03);
        req.push(host_bytes.len() as u8);
        req.extend_from_slice(host_bytes);
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    stream
        .write_all(&req)
        .await
        .map_err(|e| ZaloApiError::Message(format!("socks5 connect write: {e}")))?;

    let mut hdr = [0u8; 4];
    stream
        .read_exact(&mut hdr)
        .await
        .map_err(|e| ZaloApiError::Message(format!("socks5 connect read: {e}")))?;
    if hdr[0] != 0x05 || hdr[1] != 0x00 {
        return Err(ZaloApiError::Message(format!(
            "socks5: connect failed (reply=0x{:02x})",
            hdr[1]
        )));
    }
    match hdr[3] {
        0x01 => {
            let mut skip = [0u8; 6];
            stream
                .read_exact(&mut skip)
                .await
                .map_err(|e| ZaloApiError::Message(format!("socks5 addr read: {e}")))?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream
                .read_exact(&mut len)
                .await
                .map_err(|e| ZaloApiError::Message(format!("socks5 domain len read: {e}")))?;
            let mut skip = vec![0u8; len[0] as usize + 2];
            stream
                .read_exact(&mut skip)
                .await
                .map_err(|e| ZaloApiError::Message(format!("socks5 domain read: {e}")))?;
        }
        0x04 => {
            let mut skip = [0u8; 18];
            stream
                .read_exact(&mut skip)
                .await
                .map_err(|e| ZaloApiError::Message(format!("socks5 ipv6 read: {e}")))?;
        }
        _ => {
            return Err(ZaloApiError::Message(
                "socks5: unsupported address type".into(),
            ));
        }
    }
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_proxy_spec_handles_http_socks_and_rejects_crlf() {
        let http = parse_proxy_spec("http://alice:p%40ss@proxy.corp:8080").unwrap();
        assert_eq!(http.scheme, ProxyScheme::Http);
        assert_eq!(http.host, "proxy.corp");
        assert_eq!(http.port, 8080);
        assert_eq!(http.username.as_deref(), Some("alice"));
        assert_eq!(http.password.as_deref(), Some("p@ss"));

        let socks = parse_proxy_spec("socks5h://127.0.0.1:1080").unwrap();
        assert_eq!(socks.scheme, ProxyScheme::Socks5);
        assert_eq!(socks.port, 1080);

        assert!(parse_proxy_spec("http://evil.com\r\nX-Injected: 1").is_none());
        assert!(parse_proxy_spec("http://proxy.local:0").is_none());
        assert!(parse_proxy_spec("ftp://proxy.local:21").is_none());
    }

    #[tokio::test]
    async fn http_connect_preserves_pipelined_bytes_and_caps_oversized_headers() {
        use tokio::net::TcpListener;

        // 1. Valid 200 response followed immediately by pipelined tunnel payload bytes.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = [0u8; 512];
            let _ = sock.read(&mut req_buf).await.unwrap();
            sock.write_all(
                b"HTTP/1.1 200 Connection Established\r\nProxy-Agent: test\r\n\r\nTLS_HELLO",
            )
            .await
            .unwrap();
        });
        let proxy = ProxySpec {
            scheme: ProxyScheme::Http,
            host: "127.0.0.1".to_string(),
            port: addr.port(),
            username: None,
            password: None,
            raw_url: format!("http://127.0.0.1:{}", addr.port()),
        };
        let mut tunnel = open_proxied_tunnel(&proxy, "chat.zalo.me", 443)
            .await
            .unwrap();
        let mut payload = [0u8; 9];
        tunnel.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"TLS_HELLO");
        server.await.unwrap();

        // 2. Oversized response without newlines must be rejected at MAX_CONNECT_HEADER_BYTES.
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let server2 = tokio::spawn(async move {
            let (mut sock, _) = listener2.accept().await.unwrap();
            let mut req_buf = [0u8; 512];
            let _ = sock.read(&mut req_buf).await.unwrap();
            let flood = vec![b'A'; MAX_CONNECT_HEADER_BYTES + 256];
            let _ = sock.write_all(&flood).await;
        });
        let proxy2 = ProxySpec {
            port: addr2.port(),
            raw_url: format!("http://127.0.0.1:{}", addr2.port()),
            ..proxy
        };
        let err = open_proxied_tunnel(&proxy2, "chat.zalo.me", 443)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("exceed limit"));
        server2.await.unwrap();
    }

    #[test]
    fn no_proxy_rules_match_domains_ports_and_wildcards() {
        let rules = vec![".internal.corp,localhost,api.example.com:8443".to_string()];
        assert!(host_matches_no_proxy(
            "sub.internal.corp",
            Some(443),
            &rules
        ));
        assert!(host_matches_no_proxy("internal.corp", Some(443), &rules));
        assert!(host_matches_no_proxy("api.example.com", Some(8443), &rules));
        assert!(!host_matches_no_proxy("api.example.com", Some(443), &rules));
        assert!(!host_matches_no_proxy("chat.zalo.me", Some(443), &rules));
    }

    #[test]
    fn parse_macos_scutil_and_windows_registry_proxies() {
        let scutil = r#"
<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
  }
  HTTPEnable : 1
  HTTPPort : 8888
  HTTPProxy : 10.0.0.2
  HTTPSEnable : 1
  HTTPSPort : 8443
  HTTPSProxy : proxy.apple.local
  SOCKSEnable : 0
}
"#;
        let mac = parse_scutil_proxy(scutil);
        assert_eq!(
            mac.https_proxy.as_deref(),
            Some("http://proxy.apple.local:8443")
        );
        assert_eq!(mac.http_proxy.as_deref(), Some("http://10.0.0.2:8888"));
        assert_eq!(mac.socks_proxy, None);
        assert_eq!(mac.no_proxy, vec!["*.local", "169.254/16"]);

        let reg = r#"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    http=10.1.1.1:8080;https=10.1.1.2:8443;socks=10.1.1.3:1080
    ProxyOverride  REG_SZ    *.corp.local;<local>
"#;
        let win = parse_windows_reg_proxy(reg);
        assert_eq!(win.http_proxy.as_deref(), Some("http://10.1.1.1:8080"));
        assert_eq!(win.https_proxy.as_deref(), Some("http://10.1.1.2:8443"));
        assert_eq!(win.socks_proxy.as_deref(), Some("socks5h://10.1.1.3:1080"));
        assert_eq!(win.no_proxy, vec!["*.corp.local;<local>"]);
    }
}
