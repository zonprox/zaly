//! Pure-Rust cross-platform single-instance lock with bring-to-front IPC activation.
//!
//! Uses a loopback TCP listener bound to `127.0.0.1:0` and a private (`0600`) lockfile
//! `<data_dir>/zaly.instance` containing `<port>:<128-bit-hex-token>`. When a second
//! instance launches, it sends `ACTIVATE <token>\n` to the running primary instance,
//! receives `OK\n`, and exits cleanly while the primary instance raises its window.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ring::hmac;
use ring::rand::{SecureRandom as _, SystemRandom};

const INSTANCE_FILE: &str = "zaly.instance";
const CONNECT_TIMEOUT: Duration = Duration::from_millis(500);
const IO_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_IPC_LINE_BYTES: u64 = 256;

/// Active single-instance lock guard. Drops the lockfile and stops the listener thread on exit.
pub struct SingleInstanceGuard {
    lock_path: PathBuf,
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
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
        let lock_path = data_dir.join(INSTANCE_FILE);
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
                    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
                    let mut line = String::new();
                    let ok = {
                        let mut reader = BufReader::new((&stream).take(MAX_IPC_LINE_BYTES));
                        reader.read_line(&mut line).is_ok()
                    };
                    if !ok {
                        continue;
                    }
                    let trimmed = line.trim();
                    let Some(rest) = trimmed.strip_prefix("ACTIVATE ") else {
                        continue;
                    };
                    let mut parts = rest.split_ascii_whitespace();
                    let Some(client_mac) = parts.next() else {
                        continue;
                    };
                    let Some(nonce) = parts.next() else {
                        continue;
                    };
                    if parts.next().is_some()
                        || nonce.len() != 32
                        || !nonce.bytes().all(|b| b.is_ascii_hexdigit())
                    {
                        continue;
                    }
                    let expected_client_mac = compute_ipc_mac(&expected_token, "client", nonce);
                    if constant_time_eq(client_mac.as_bytes(), expected_client_mac.as_bytes()) {
                        // Invoke activation before acknowledging OK so the second instance
                        // observes strict happens-before completion upon receiving OK.
                        on_activate();
                        let server_mac = compute_ipc_mac(&expected_token, "server", nonce);
                        let reply = format!("OK {server_mac}\n");
                        let _ = stream.write_all(reply.as_bytes());
                        let _ = stream.flush();
                    }
                }
            });

        Ok(Some(Self {
            lock_path,
            port,
            token,
            stop,
        }))
    }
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
    if port == 0 || tok.len() != 32 || !tok.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some((port, tok.to_string()))
}

fn write_lock_file(path: &Path, port: u16, token: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("single-instance dir: {e}"))?;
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

fn try_activate_existing(port: u16, token: &str) -> bool {
    let Ok(nonce) = generate_hex_128() else {
        return false;
    };
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let client_mac = compute_ipc_mac(token, "client", &nonce);
    let msg = format!("ACTIVATE {client_mac} {nonce}\n");
    if stream.write_all(msg.as_bytes()).is_err() || stream.flush().is_err() {
        return false;
    }
    let mut reply = String::new();
    let mut reader = BufReader::new(stream.take(MAX_IPC_LINE_BYTES));
    if reader.read_line(&mut reply).is_err() {
        return false;
    }
    let expected_reply = format!("OK {}", compute_ipc_mac(token, "server", &nonce));
    constant_time_eq(reply.trim().as_bytes(), expected_reply.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn second_instance_activates_first_and_returns_none() {
        let dir = std::env::temp_dir().join(format!(
            "zaly-single-inst-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("dir");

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
}
