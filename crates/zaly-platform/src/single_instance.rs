//! Pure-Rust cross-platform single-instance lock with bring-to-front and `OPEN_LINK` IPC.
//!
//! Uses a loopback TCP listener bound to `127.0.0.1:0` and a private (`0600`) lockfile
//! (`<data_dir>/zaly.instance`, `<data_dir>/accounts/<uid>/zaly.instance`, or
//! `<data_dir>/accounts/.staging-<pid>.instance`) containing `<port>:<128-bit-hex-token>`.
//! When a second instance launches, it sends HMAC-SHA256 authenticated `ACTIVATE` or
//! `OPEN_LINK` commands to the running instance, receives `OK <server_mac>\n`, and exits cleanly.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ring::hmac;
use ring::rand::{SecureRandom as _, SystemRandom};
use zalo_domain::model::auth::AccountProfileTarget;

use crate::paths::account_instance_lock_path;

const INSTANCE_FILE: &str = "zaly.instance";
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const IO_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_IPC_LINE_BYTES: u64 = 512;

/// Callback invoked when a running instance receives an authenticated `OPEN_LINK` IPC command.
pub type OpenLinkCallback = Arc<dyn Fn(String) + Send + Sync>;

/// Active single-instance lock guard. Drops the lockfile and stops the listener thread on exit.
pub struct SingleInstanceGuard {
    lock_path: PathBuf,
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
}

/// Resolve the single-instance lock path for a given account profile target.
pub fn lock_path_for_profile(data_dir: &Path, profile: &AccountProfileTarget) -> PathBuf {
    match profile {
        AccountProfileTarget::PrimaryOrDefault => data_dir.join(INSTANCE_FILE),
        AccountProfileTarget::Account(uid) => account_instance_lock_path(data_dir, uid)
            .unwrap_or_else(|| data_dir.join(INSTANCE_FILE)),
        AccountProfileTarget::AddAccountStaging => data_dir
            .join("accounts")
            .join(format!(".staging-{}.instance", std::process::id())),
    }
}

/// Validate a canonical Zalo group invite link (`https://zalo.me/g/<code>`).
pub fn is_valid_open_link_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed != url
        || trimmed.is_empty()
        || trimmed.len() > 256
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return false;
    }
    let Some(code) = trimmed.strip_prefix("https://zalo.me/g/") else {
        return false;
    };
    !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Discover candidate instance lock paths for delivering `OPEN_LINK` when launched without
/// `--account`: `<data_dir>/zaly.instance` first, then `<data_dir>/accounts/<uid>/zaly.instance`
/// ordered by `last_active_ms DESC`.
pub fn discover_active_instance_locks(data_dir: &Path) -> Vec<PathBuf> {
    let mut paths = vec![data_dir.join(INSTANCE_FILE)];
    let (_, mut accounts) = crate::settings::read_accounts_registry(data_dir);
    accounts.sort_by_key(|a| std::cmp::Reverse(a.last_active_ms));
    for acct in accounts {
        if let Some(p) = account_instance_lock_path(data_dir, &acct.uid)
            && !paths.contains(&p)
        {
            paths.push(p);
        }
    }
    paths
}

impl SingleInstanceGuard {
    /// Attempt to claim the single-instance lock for `data_dir`.
    ///
    /// - Returns `Ok(None)` if an existing instance is alive and acknowledged activation.
    /// - Returns `Ok(Some(guard))` if this process now owns the primary instance.
    pub fn acquire(
        data_dir: &Path,
        on_activate: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Option<Self>, String> {
        Self::acquire_at(data_dir.join(INSTANCE_FILE), on_activate, None)
    }

    /// Attempt to claim the profile-scoped single-instance lock, optionally handling
    /// authenticated `OPEN_LINK` IPC commands.
    pub fn acquire_for_profile(
        data_dir: &Path,
        profile: &AccountProfileTarget,
        on_activate: Arc<dyn Fn() + Send + Sync>,
        on_open_link: Option<OpenLinkCallback>,
    ) -> Result<Option<Self>, String> {
        let lock_path = lock_path_for_profile(data_dir, profile);
        Self::acquire_at(lock_path, on_activate, on_open_link)
    }

    /// Attempt to claim the single-instance lock at an explicit `lock_path`.
    pub fn acquire_at(
        lock_path: PathBuf,
        on_activate: Arc<dyn Fn() + Send + Sync>,
        on_open_link: Option<OpenLinkCallback>,
    ) -> Result<Option<Self>, String> {
        if let Some((port, token)) = read_lock_file(&lock_path)
            && try_activate_existing(port, &token)
        {
            return Ok(None);
        }

        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .map_err(|e| format!("single-instance bind: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("single-instance local_addr: {e}"))?
            .port();
        let token = generate_hex_128()?;

        write_lock_file(&lock_path, port, &token)?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let expected_token = token.clone();
        let _ = std::thread::Builder::new()
            .name("zaly-single-instance".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if stop_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut stream) = incoming else {
                        continue;
                    };
                    handle_ipc_connection(
                        &mut stream,
                        &expected_token,
                        &on_activate,
                        &on_open_link,
                    );
                }
            });

        Ok(Some(Self {
            lock_path,
            port,
            token,
            stop,
        }))
    }

    /// Path to the lockfile owned by this guard.
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }
}

fn handle_ipc_connection(
    stream: &mut TcpStream,
    expected_token: &str,
    on_activate: &Arc<dyn Fn() + Send + Sync>,
    on_open_link: &Option<OpenLinkCallback>,
) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let mut line = String::new();
    let ok = {
        let mut reader = BufReader::new((&*stream).take(MAX_IPC_LINE_BYTES));
        reader.read_line(&mut line).is_ok()
    };
    if !ok {
        return;
    }
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("ACTIVATE ") {
        let mut parts = rest.split_ascii_whitespace();
        let (Some(client_mac), Some(nonce), None) = (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        if !is_valid_nonce(nonce) {
            return;
        }
        let expected_client_mac = compute_ipc_mac(expected_token, "client", nonce);
        if constant_time_eq(client_mac.as_bytes(), expected_client_mac.as_bytes()) {
            // Invoke activation before acknowledging OK so the second instance
            // observes strict happens-before completion upon receiving OK.
            on_activate();
            let server_mac = compute_ipc_mac(expected_token, "server", nonce);
            let reply = format!("OK {server_mac}\n");
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.flush();
        }
    } else if let Some(rest) = trimmed.strip_prefix("OPEN_LINK ") {
        let mut parts = rest.split_ascii_whitespace();
        let (Some(clean_url), Some(client_mac), Some(nonce), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        if !is_valid_nonce(nonce) || !is_valid_open_link_url(clean_url) {
            return;
        }
        let expected_client_mac = compute_open_link_mac(expected_token, clean_url, nonce);
        if constant_time_eq(client_mac.as_bytes(), expected_client_mac.as_bytes()) {
            if let Some(cb) = on_open_link {
                cb(clean_url.to_string());
            }
            on_activate();
            let server_mac = compute_ipc_mac(expected_token, "server", nonce);
            let reply = format!("OK {server_mac}\n");
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.flush();
        }
    }
}

fn is_valid_nonce(nonce: &str) -> bool {
    nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Unblock the accept loop cleanly.
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.port));
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(50));
        // Only remove lock file if it still belongs to this instance.
        if let Some((p, t)) = read_lock_file(&self.lock_path)
            && p == self.port
            && t == self.token
        {
            let _ = std::fs::remove_file(&self.lock_path);
        }
    }
}

fn profile_lock_candidates(data_dir: &Path, uid: &str) -> Vec<PathBuf> {
    let mut paths = Vec::with_capacity(2);
    if let Some(acc_lock) = account_instance_lock_path(data_dir, uid) {
        paths.push(acc_lock);
    }
    if crate::settings::is_primary_profile_uid(data_dir, uid) {
        let primary_lock = data_dir.join(INSTANCE_FILE);
        if !paths.contains(&primary_lock) {
            paths.push(primary_lock);
        }
    }
    paths
}

/// Probe and activate an already-running process for account `uid`.
///
/// Checks `<data_dir>/accounts/<uid>/zaly.instance`, and also `<data_dir>/zaly.instance`
/// when `uid` matches the active primary/default profile.
pub fn try_activate_profile(data_dir: &Path, uid: &str) -> bool {
    for lock_path in profile_lock_candidates(data_dir, uid) {
        if let Some((port, token)) = read_lock_file(&lock_path)
            && try_activate_existing(port, &token)
        {
            return true;
        }
    }
    false
}

/// Return `true` if a live instance socket is currently listening for account `uid`
/// (either via `<data_dir>/accounts/<uid>/zaly.instance` or, for the primary account,
/// `<data_dir>/zaly.instance`).
pub fn is_profile_instance_running(data_dir: &Path, uid: &str) -> bool {
    for lock_path in profile_lock_candidates(data_dir, uid) {
        if let Some((port, _)) = read_lock_file(&lock_path) {
            let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
            if TcpStream::connect_timeout(&addr, Duration::from_millis(50)).is_ok() {
                return true;
            }
        }
    }
    false
}

/// Send an authenticated `OPEN_LINK` command to an explicit `lock_path`.
pub fn try_send_open_link_to_lock(lock_path: &Path, clean_url: &str) -> bool {
    if !is_valid_open_link_url(clean_url) {
        return false;
    }
    let Some((port, token)) = read_lock_file(lock_path) else {
        return false;
    };
    try_send_open_link_existing(port, &token, clean_url)
}

/// Attempt to deliver `clean_url` via `OPEN_LINK` IPC to a running instance matching `profile`.
/// When `profile` is [`AccountProfileTarget::PrimaryOrDefault`], probes `<data_dir>/zaly.instance`
/// first and then active `accounts/<uid>/zaly.instance` sockets ordered by `last_active_ms DESC`.
pub fn try_send_open_link(
    data_dir: &Path,
    profile: &AccountProfileTarget,
    clean_url: &str,
) -> bool {
    if !is_valid_open_link_url(clean_url) {
        return false;
    }
    match profile {
        AccountProfileTarget::AddAccountStaging => false,
        AccountProfileTarget::Account(uid) => account_instance_lock_path(data_dir, uid)
            .is_some_and(|p| try_send_open_link_to_lock(&p, clean_url)),
        AccountProfileTarget::PrimaryOrDefault => discover_active_instance_locks(data_dir)
            .into_iter()
            .any(|lock_path| try_send_open_link_to_lock(&lock_path, clean_url)),
    }
}

fn generate_hex_128() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "single-instance token rng failed".to_string())?;
    Ok(hex_encode(&bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn compute_ipc_mac(secret_token: &str, role: &str, nonce: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret_token.as_bytes());
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(role.as_bytes());
    ctx.update(b":");
    ctx.update(nonce.as_bytes());
    hex_encode(ctx.sign().as_ref())
}

fn compute_open_link_mac(secret_token: &str, clean_url: &str, nonce: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret_token.as_bytes());
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(b"open_link:");
    ctx.update(clean_url.as_bytes());
    ctx.update(b":");
    ctx.update(nonce.as_bytes());
    hex_encode(ctx.sign().as_ref())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn read_lock_file(path: &Path) -> Option<(u16, String)> {
    let raw = std::fs::read_to_string(path).ok()?;
    let (p_str, tok) = raw.trim().split_once(':')?;
    let port: u16 = p_str.parse().ok()?;
    if port == 0 || !is_valid_nonce(tok) {
        return None;
    }
    Some((port, tok.to_string()))
}

fn write_lock_file(path: &Path, port: u16, token: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("single-instance dir: {e}"))?;
        crate::process::set_dir_mode_0700(parent);
    }
    let payload = format!("{port}:{token}\n");
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&tmp)
        .map_err(|e| format!("single-instance open: {e}"))?;
    f.write_all(payload.as_bytes())
        .map_err(|e| format!("single-instance write: {e}"))?;
    drop(f);
    #[cfg(windows)]
    let _ = std::fs::remove_file(path);
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("single-instance rename: {e}")
    })
}

fn send_ipc_line(port: u16, token: &str, nonce: &str, line: &str) -> bool {
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    if stream.write_all(line.as_bytes()).is_err() || stream.flush().is_err() {
        return false;
    }
    let mut reply = String::new();
    let mut reader = BufReader::new(stream.take(MAX_IPC_LINE_BYTES));
    if reader.read_line(&mut reply).is_err() {
        return false;
    }
    let expected_reply = format!("OK {}", compute_ipc_mac(token, "server", nonce));
    constant_time_eq(reply.trim().as_bytes(), expected_reply.as_bytes())
}

fn try_activate_existing(port: u16, token: &str) -> bool {
    let Ok(nonce) = generate_hex_128() else {
        return false;
    };
    let client_mac = compute_ipc_mac(token, "client", &nonce);
    let msg = format!("ACTIVATE {client_mac} {nonce}\n");
    send_ipc_line(port, token, &nonce, &msg)
}

fn try_send_open_link_existing(port: u16, token: &str, clean_url: &str) -> bool {
    let Ok(nonce) = generate_hex_128() else {
        return false;
    };
    let client_mac = compute_open_link_mac(token, clean_url, &nonce);
    let msg = format!("OPEN_LINK {clean_url} {client_mac} {nonce}\n");
    if msg.len() as u64 > MAX_IPC_LINE_BYTES {
        return false;
    }
    send_ipc_line(port, token, &nonce, &msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "zaly-single-inst-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).expect("dir");
        d
    }

    #[test]
    fn second_instance_activates_first_and_returns_none() {
        let dir = temp_dir("basic");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        let first = SingleInstanceGuard::acquire(
            &dir,
            Arc::new(move || {
                hits_cb.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .expect("first acquire")
        .expect("must own primary");

        let second = SingleInstanceGuard::acquire(&dir, Arc::new(|| {})).expect("second acquire");
        assert!(second.is_none(), "second launch must delegate to first");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        drop(first);
        assert!(!dir.join(INSTANCE_FILE).exists());

        // After primary exits, a new instance can acquire cleanly.
        let third = SingleInstanceGuard::acquire(&dir, Arc::new(|| {}))
            .expect("third acquire")
            .expect("must acquire after primary dropped");
        drop(third);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_link_ipc_authenticates_hmac_and_rejects_tampered_or_evil_urls() {
        let dir = temp_dir("openlink");
        let activations = Arc::new(AtomicUsize::new(0));
        let links = Arc::new(Mutex::new(Vec::<String>::new()));

        let act_cb = Arc::clone(&activations);
        let links_cb = Arc::clone(&links);
        let guard = SingleInstanceGuard::acquire_for_profile(
            &dir,
            &AccountProfileTarget::Account("u100".into()),
            Arc::new(move || {
                act_cb.fetch_add(1, Ordering::SeqCst);
            }),
            Some(Arc::new(move |url| {
                links_cb.lock().unwrap().push(url);
            })),
        )
        .expect("acquire")
        .expect("primary");

        // Reject invalid URLs before connecting.
        assert!(!try_send_open_link(
            &dir,
            &AccountProfileTarget::Account("u100".into()),
            "https://evil.example/g/abc"
        ));

        // Tampered HMAC directly over TCP must be rejected.
        let (port, _token) = read_lock_file(guard.lock_path()).unwrap();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
        let mut bad_stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).unwrap();
        bad_stream
            .write_all(b"OPEN_LINK https://zalo.me/g/abc123 0000000000000000 0123456789abcdef0123456789abcdef\n")
            .unwrap();
        let mut bad_reply = String::new();
        let _ = BufReader::new(bad_stream).read_line(&mut bad_reply);
        assert!(bad_reply.is_empty());
        assert!(links.lock().unwrap().is_empty());
        assert_eq!(activations.load(Ordering::SeqCst), 0);

        // Valid authenticated OPEN_LINK succeeds and invokes callback + activation.
        assert!(try_send_open_link(
            &dir,
            &AccountProfileTarget::Account("u100".into()),
            "https://zalo.me/g/abc123"
        ));
        assert_eq!(
            links.lock().unwrap().as_slice(),
            &["https://zalo.me/g/abc123".to_string()]
        );
        assert_eq!(activations.load(Ordering::SeqCst), 1);

        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_link_default_profile_discovers_active_account_by_last_active_desc() {
        let dir = temp_dir("discover");
        std::fs::write(
            crate::paths::accounts_registry_path(&dir),
            r#"[
                {"uid":"old_u","display_name":"Old","avatar":"","keyring_entry":"master_key_v1_old_u","last_active_ms":100},
                {"uid":"new_u","display_name":"New","avatar":"","keyring_entry":"master_key_v1_new_u","last_active_ms":500}
            ]"#,
        )
        .unwrap();

        let links_old = Arc::new(Mutex::new(Vec::<String>::new()));
        let links_new = Arc::new(Mutex::new(Vec::<String>::new()));
        let l_old = Arc::clone(&links_old);
        let l_new = Arc::clone(&links_new);

        let g_old = SingleInstanceGuard::acquire_for_profile(
            &dir,
            &AccountProfileTarget::Account("old_u".into()),
            Arc::new(|| {}),
            Some(Arc::new(move |u| l_old.lock().unwrap().push(u))),
        )
        .unwrap()
        .unwrap();
        let g_new = SingleInstanceGuard::acquire_for_profile(
            &dir,
            &AccountProfileTarget::Account("new_u".into()),
            Arc::new(|| {}),
            Some(Arc::new(move |u| l_new.lock().unwrap().push(u))),
        )
        .unwrap()
        .unwrap();

        // No primary zaly.instance exists; PrimaryOrDefault must deliver to new_u (highest last_active_ms).
        assert!(try_send_open_link(
            &dir,
            &AccountProfileTarget::PrimaryOrDefault,
            "https://zalo.me/g/team99"
        ));
        assert_eq!(
            links_new.lock().unwrap().as_slice(),
            &["https://zalo.me/g/team99".to_string()]
        );
        assert!(links_old.lock().unwrap().is_empty());

        drop(g_new);
        drop(g_old);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn try_activate_profile_finds_running_primary_or_default_instance() {
        let dir = temp_dir("primary-split");
        std::fs::write(
            crate::paths::accounts_registry_path(&dir),
            r#"{
                "primary_uid": "uid_primary",
                "accounts": [
                    {"uid":"uid_primary","display_name":"Primary","avatar":"","keyring_entry":"master_key_v1","last_active_ms":500},
                    {"uid":"uid_secondary","display_name":"Secondary","avatar":"","keyring_entry":"master_key_v1_uid_secondary","last_active_ms":100}
                ]
            }"#,
        )
        .unwrap();

        let activations = Arc::new(AtomicUsize::new(0));
        let act_cb = Arc::clone(&activations);
        let primary_guard = SingleInstanceGuard::acquire_for_profile(
            &dir,
            &AccountProfileTarget::PrimaryOrDefault,
            Arc::new(move || {
                act_cb.fetch_add(1, Ordering::SeqCst);
            }),
            None,
        )
        .expect("acquire primary")
        .expect("must own primary");

        assert!(is_profile_instance_running(&dir, "uid_primary"));
        assert!(!is_profile_instance_running(&dir, "uid_secondary"));

        // Secondary account must NOT match PrimaryOrDefault's zaly.instance lock.
        assert!(!try_activate_profile(&dir, "uid_secondary"));
        assert_eq!(activations.load(Ordering::SeqCst), 0);

        // Primary account MUST match and activate PrimaryOrDefault's zaly.instance lock.
        assert!(try_activate_profile(&dir, "uid_primary"));
        assert_eq!(activations.load(Ordering::SeqCst), 1);

        drop(primary_guard);
        assert!(!is_profile_instance_running(&dir, "uid_primary"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
