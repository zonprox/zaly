//! SQLCipher connection management, WAL reader/search pools, plaintext migration, and account switching.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once};

use zalo_domain::paths::{MASTER_KEY_ENTRY, account_dir};

use super::Db;
use super::migrations::{init_schema, load_fts_ready_from_conn, load_partial_idx_ready_from_conn};
use super::repos::{load_deleted_ids_from_conn, load_trashed_or_hidden_from_conn, now_seconds};
use crate::vault;

const WRITE_CACHE_KIB: i32 = 10_000;
const READ_CACHE_KIB: i32 = 6_000;
const SEARCH_CACHE_KIB: i32 = 4_000;

pub(crate) fn resolve_account_db_key_for_entry(
    uid: &str,
    keyring_entry: &str,
) -> Result<Option<String>, String> {
    #[cfg(not(test))]
    {
        vault::try_db_key_hex_for_entry(uid, keyring_entry).map(Some)
    }
    #[cfg(test)]
    {
        Ok(vault::try_db_key_hex_for_entry(uid, keyring_entry).ok())
    }
}

pub(crate) fn read_account_uid_from_db_with_key(
    path: &Path,
    uid_hint: Option<&str>,
    key_hex_override: Option<&str>,
) -> Option<String> {
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()?;
    if !is_plaintext_sqlite_file(path) {
        let owned_key = if let Some(k) = key_hex_override {
            k.to_string()
        } else {
            uid_hint.and_then(|u| vault::try_db_key_hex(u).ok())?
        };
        let apply_res = apply_sqlcipher_key(&conn, &owned_key);
        vault::zeroize_string(owned_key);
        apply_res.ok()?;
    }
    let _ = conn.busy_timeout(std::time::Duration::from_millis(5000));
    conn.query_row(
        "SELECT value FROM settings WHERE key='account_uid'",
        [],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
}

fn move_sqlite_bundle(src: &Path, dst: &Path) {
    let _ = std::fs::rename(src, dst);
    for suffix in ["-wal", "-shm", "-journal"] {
        let s = PathBuf::from(format!("{}{suffix}", src.display()));
        if s.exists() {
            let d = PathBuf::from(format!("{}{suffix}", dst.display()));
            let _ = std::fs::rename(&s, &d);
        }
    }
}

/// Prepare dedicated DB path `<data_dir>/accounts/<uid>/zaly.db`.
/// If a legacy `zaly.db` exists at the root:
/// - Matching `account_uid == uid` -> migrate intact into the account directory.
/// - Missing `account_uid` or mismatched `uid` -> back up to `zaly.legacy.db.bak` so the new account starts clean.
fn prepare_account_db_path(
    data_dir: &Path,
    uid: &str,
    db_key: Option<&str>,
) -> Result<PathBuf, String> {
    let acct_dir =
        account_dir(data_dir, uid).ok_or_else(|| format!("invalid account uid: {uid}"))?;
    std::fs::create_dir_all(&acct_dir).map_err(|e| {
        format!(
            "failed to create account directory {}: {e}",
            acct_dir.display()
        )
    })?;
    vault::set_dir_mode_0700(&acct_dir);
    let target = acct_dir.join("zaly.db");
    let legacy = data_dir.join("zaly.db");
    if !target.exists() && legacy.exists() {
        let legacy_uid = read_account_uid_from_db_with_key(&legacy, Some(uid), db_key);
        if legacy_uid.as_deref() == Some(uid) {
            move_sqlite_bundle(&legacy, &target);
            eprintln!("[db] migrated account DB to {}", target.display());
        } else {
            let mut bak = data_dir.join("zaly.legacy.db.bak");
            if bak.exists() {
                bak = data_dir.join(format!("zaly.legacy-{}.db.bak", now_seconds()));
            }
            move_sqlite_bundle(&legacy, &bak);
            eprintln!(
                "[db] backed up legacy DB (unscoped or different account) to {} -> initializing fresh DB for active uid",
                bak.display()
            );
        }
    }
    Ok(target)
}

pub(crate) fn is_plaintext_sqlite_file(path: &Path) -> bool {
    use std::io::Read as _;
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut hdr = [0u8; 16];
    f.read_exact(&mut hdr).is_ok() && &hdr == b"SQLite format 3\0"
}

fn remove_sqlite_sidecars(path: &Path) {
    for suffix in ["-wal", "-shm", "-journal"] {
        let s = PathBuf::from(format!("{}{suffix}", path.display()));
        if s.exists() {
            let _ = std::fs::remove_file(&s);
        }
    }
}

/// Ensure SQLCipher's process-global C state (`sqlcipher_init`) is initialized once behind an
/// acquire/release `Once` fence before any concurrent thread executes `PRAGMA key` (prevents an
/// ARM64/multi-thread race on `static volatile int sqlcipher_init` in SQLCipher).
fn ensure_sqlcipher_initialized() {
    static SQLCIPHER_READY: Once = Once::new();
    SQLCIPHER_READY.call_once(|| {
        if let Ok(conn) = rusqlite::Connection::open_in_memory() {
            let _ = conn.query_row("PRAGMA cipher_version;", [], |_| Ok(()));
        }
    });
}

pub(crate) fn apply_sqlcipher_key(
    conn: &rusqlite::Connection,
    key_hex: &str,
) -> Result<(), String> {
    ensure_sqlcipher_initialized();
    let k = key_hex.trim();
    if k.len() != 64 || !k.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid SQLCipher key (expected 64 hex chars)".to_string());
    }
    conn.execute_batch(&format!("PRAGMA key = \"x'{k}'\";"))
        .map_err(|e| format!("failed to apply SQLCipher key: {e}"))
}

/// Safe, atomic migration from plain SQLite -> SQLCipher AES-256 (`sqlcipher_export`).
/// Replaces the original file only after verifying `PRAGMA quick_check = ok` on the temporary encrypted copy.
fn migrate_plaintext_to_sqlcipher(path: &Path, key_hex: &str) -> Result<(), String> {
    let k = key_hex.trim();
    if k.len() != 64 || !k.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid SQLCipher key".to_string());
    }
    let tmp_path = PathBuf::from(format!("{}.enc.tmp", path.display()));
    let _ = std::fs::remove_file(&tmp_path);
    remove_sqlite_sidecars(&tmp_path);
    if let Some(parent) = tmp_path.parent() {
        vault::set_dir_mode_0700(parent);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp_path)
            .map_err(|e| {
                format!(
                    "failed to create temporary encrypted DB file 0600 {}: {e}",
                    tmp_path.display()
                )
            })?;
    }

    let escaped_tmp = tmp_path.to_string_lossy().replace('\'', "''");
    {
        let plain = rusqlite::Connection::open(path).map_err(|e| {
            format!(
                "failed to open plaintext DB for encryption {}: {e}",
                path.display()
            )
        })?;
        let _ = plain.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA wal_checkpoint(TRUNCATE);");
        let attach_sql = format!("ATTACH DATABASE '{escaped_tmp}' AS encrypted KEY \"x'{k}'\";");
        plain
            .execute_batch(&attach_sql)
            .map_err(|e| format!("failed to attach temporary encrypted DB: {e}"))?;
        let export_res = plain.query_row("SELECT sqlcipher_export('encrypted');", [], |_| Ok(()));
        let _ = plain.execute_batch("DETACH DATABASE encrypted;");
        if let Err(e) = export_res {
            let _ = std::fs::remove_file(&tmp_path);
            remove_sqlite_sidecars(&tmp_path);
            return Err(format!("sqlcipher_export failed: {e}"));
        }
    }

    // Verify integrity of the temporary encrypted copy before replacing the original file.
    {
        let check_conn = rusqlite::Connection::open(&tmp_path)
            .map_err(|e| format!("failed to reopen temporary encrypted DB: {e}"))?;
        apply_sqlcipher_key(&check_conn, k)?;
        let qc: String = check_conn
            .query_row("PRAGMA quick_check;", [], |r| r.get(0))
            .map_err(|e| format!("encrypted DB quick_check failed: {e}"))?;
        if !qc.eq_ignore_ascii_case("ok") {
            let _ = std::fs::remove_file(&tmp_path);
            remove_sqlite_sidecars(&tmp_path);
            return Err(format!("encrypted DB quick_check did not pass: {qc}"));
        }
    }
    vault::set_file_mode_0600(&tmp_path);
    remove_sqlite_sidecars(&tmp_path);

    let bak_path = PathBuf::from(format!("{}.plain.bak", path.display()));
    let _ = std::fs::remove_file(&bak_path);
    remove_sqlite_sidecars(path);
    std::fs::rename(path, &bak_path)
        .map_err(|e| format!("failed to create backup before switching to encrypted DB: {e}"))?;
    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::rename(&bak_path, path);
        return Err(format!(
            "failed to move encrypted DB into primary path: {e}"
        ));
    }
    let _ = std::fs::remove_file(&bak_path);
    vault::set_file_mode_0600(path);
    eprintln!(
        "[db] migrated and encrypted database with SQLCipher AES-256: {}",
        path.display()
    );
    Ok(())
}

pub(crate) fn open_connection_at(
    path: &Path,
    db_key_hex: Option<&str>,
) -> Result<rusqlite::Connection, String> {
    open_connection_at_with_timeout(path, db_key_hex, 5000)
}

pub(crate) fn open_connection_at_with_timeout(
    path: &Path,
    db_key_hex: Option<&str>,
    busy_ms: u64,
) -> Result<rusqlite::Connection, String> {
    ensure_sqlcipher_initialized();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create data directory {}: {e}", parent.display()))?;
    }

    let existed_nonempty = std::fs::metadata(path)
        .map(|m| m.len() >= 16)
        .unwrap_or(false);
    let was_plaintext = existed_nonempty && is_plaintext_sqlite_file(path);

    if let Some(key_hex) = db_key_hex {
        if was_plaintext {
            migrate_plaintext_to_sqlcipher(path, key_hex).map_err(|e| {
                format!(
                    "SQLCipher migration failed for {} (refusing plaintext downgrade): {e}",
                    path.display()
                )
            })?;
        }
    } else if existed_nonempty && !was_plaintext {
        return Err(
            "Database is encrypted with SQLCipher, but the OS Keyring is unavailable — enable gnome-keyring/KWallet and retry."
                .to_string(),
        );
    }

    let mut conn = rusqlite::Connection::open(path)
        .map_err(|e| format!("failed to open {}: {e}", path.display()))?;
    if let Some(key_hex) = db_key_hex {
        apply_sqlcipher_key(&conn, key_hex)?;
        let _ = conn.busy_timeout(std::time::Duration::from_millis(busy_ms));
        // Only rotate the old DB to `.locked-*.bak` on `SQLITE_NOTADB` (wrong key).
        // Transient `SQLITE_BUSY` / `SQLITE_LOCKED` errors return `Err` without touching files.
        if existed_nonempty {
            match conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
                r.get::<_, i64>(0)
            }) {
                Ok(_) => {}
                Err(rusqlite::Error::SqliteFailure(err, _))
                    if err.code == rusqlite::ErrorCode::NotADatabase =>
                {
                    drop(conn);
                    let locked_bak =
                        PathBuf::from(format!("{}.locked-{}.bak", path.display(), now_seconds()));
                    move_sqlite_bundle(path, &locked_bak);
                    eprintln!(
                        "[db] failed to unlock existing encrypted DB (SQLITE_NOTADB — keyring may have been reset); \
                         archived old DB to {} and initialized a fresh DB",
                        locked_bak.display()
                    );
                    conn = rusqlite::Connection::open(path).map_err(|e| {
                        format!("failed to recreate encrypted DB {}: {e}", path.display())
                    })?;
                    apply_sqlcipher_key(&conn, key_hex)?;
                    let _ = conn.busy_timeout(std::time::Duration::from_millis(busy_ms));
                }
                Err(e) => {
                    return Err(format!(
                        "cannot access encrypted DB {}: {e}",
                        path.display()
                    ));
                }
            }
        }
    } else {
        let _ = conn.busy_timeout(std::time::Duration::from_millis(busy_ms));
        if existed_nonempty
            && let Err(e) = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
                r.get::<_, i64>(0)
            })
        {
            return Err(format!("cannot access DB {}: {e}", path.display()));
        }
    }

    let _ = conn.execute_batch(&format!(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -{WRITE_CACHE_KIB};
         PRAGMA mmap_size = 0;
         PRAGMA busy_timeout = {busy_ms};"
    ));
    conn.set_prepared_statement_cache_capacity(64);
    vault::set_file_mode_0600(path);
    init_schema(&conn)?;
    Ok(conn)
}

fn open_read_connection_at(
    path: &Path,
    db_key_hex: Option<&str>,
    cache_kib: i32,
) -> Option<rusqlite::Connection> {
    let conn = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    if let Some(key_hex) = db_key_hex
        && apply_sqlcipher_key(&conn, key_hex).is_err()
    {
        return None;
    }
    let _ = conn.busy_timeout(std::time::Duration::from_millis(5000));
    let _ = conn.execute_batch(&format!(
        "PRAGMA query_only = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -{cache_kib};
         PRAGMA mmap_size = 0;
         PRAGMA busy_timeout = 5000;"
    ));
    conn.set_prepared_statement_cache_capacity(64);
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })
    .ok()?;
    Some(conn)
}

impl Db {
    /// Open DB at `<data_dir>/zaly.db` without encryption key (primarily for tests/fallback).
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        Self::open_with_key(data_dir, None)
    }

    /// Open DB at `<data_dir>/zaly.db` with an optional SQLCipher key (64 hex chars).
    pub fn open_with_key(data_dir: &Path, db_key_hex: Option<&str>) -> Result<Self, String> {
        let path = data_dir.join("zaly.db");
        let conn = open_connection_at(&path, db_key_hex)?;
        let deleted = load_deleted_ids_from_conn(&conn);
        let trashed_hidden = load_trashed_or_hidden_from_conn(&conn);
        let fts_ready = load_fts_ready_from_conn(&conn);
        let partial_idx_ready = load_partial_idx_ready_from_conn(&conn);
        let rc = open_read_connection_at(&path, db_key_hex, READ_CACHE_KIB);
        let sc = open_read_connection_at(&path, db_key_hex, SEARCH_CACHE_KIB);
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            read_conn: Arc::new(Mutex::new(rc)),
            search_conn: Arc::new(Mutex::new(sc)),
            search_gen: Arc::new(AtomicU64::new(0)),
            current_path: Arc::new(Mutex::new(Some(path))),
            owner_uid: Arc::new(Mutex::new(None)),
            db_gen: Arc::new(AtomicU64::new(1)),
            deleted_ids: Arc::new(Mutex::new(deleted)),
            trashed_or_hidden_ids: Arc::new(Mutex::new(trashed_hidden)),
            fts_ready: Arc::new(AtomicBool::new(fts_ready)),
            partial_idx_ready: Arc::new(AtomicBool::new(partial_idx_ready)),
            fts_backfilling: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Open an isolated DB for account `uid` at `<data_dir>/accounts/<uid>/zaly.db`
    /// (encrypted with SQLCipher AES-256 via OS Keyring entry `master_key_v1`).
    pub fn open_for_account(data_dir: &Path, uid: &str) -> Result<Self, String> {
        Self::open_for_account_with_keyring_entry(data_dir, uid, MASTER_KEY_ENTRY)
    }

    /// Open an isolated DB for account `uid` at `<data_dir>/accounts/<uid>/zaly.db`
    /// using an explicit OS Keyring `keyring_entry` (e.g. `master_key_v1` or `master_key_v1_<uid>`).
    pub fn open_for_account_with_keyring_entry(
        data_dir: &Path,
        uid: &str,
        keyring_entry: &str,
    ) -> Result<Self, String> {
        let clean_uid = uid.trim();
        let db_key = resolve_account_db_key_for_entry(clean_uid, keyring_entry)?;
        Self::open_for_account_with_key_result(data_dir, clean_uid, Ok(db_key))
    }

    /// Open an isolated SQLCipher-encrypted DB for account `uid` using an explicit 32-byte `master_key`.
    /// Enables deterministic encrypted tests in downstream crates without D-Bus Secret Service.
    pub fn open_for_account_with_master_key(
        data_dir: &Path,
        uid: &str,
        master_key: &[u8; 32],
    ) -> Result<Self, String> {
        let clean_uid = uid.trim();
        let db_key = vault::derive_db_key_hex(master_key, clean_uid);
        Self::open_for_account_with_key_result(data_dir, clean_uid, Ok(Some(db_key)))
    }

    pub(crate) fn open_for_account_with_key_result(
        data_dir: &Path,
        uid: &str,
        key_res: Result<Option<String>, String>,
    ) -> Result<Self, String> {
        let clean_uid = uid.trim();
        let db_key = key_res?;
        let path = prepare_account_db_path(data_dir, clean_uid, db_key.as_deref())?;
        let conn = open_connection_at(&path, db_key.as_deref())?;
        let _ = conn.execute(
            "INSERT INTO settings (key, value) VALUES ('account_uid', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![clean_uid],
        );
        let deleted = load_deleted_ids_from_conn(&conn);
        let trashed_hidden = load_trashed_or_hidden_from_conn(&conn);
        let fts_ready = load_fts_ready_from_conn(&conn);
        let partial_idx_ready = load_partial_idx_ready_from_conn(&conn);
        let rc = open_read_connection_at(&path, db_key.as_deref(), READ_CACHE_KIB);
        let sc = open_read_connection_at(&path, db_key.as_deref(), SEARCH_CACHE_KIB);
        if let Some(k) = db_key {
            vault::zeroize_string(k);
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            read_conn: Arc::new(Mutex::new(rc)),
            search_conn: Arc::new(Mutex::new(sc)),
            search_gen: Arc::new(AtomicU64::new(0)),
            current_path: Arc::new(Mutex::new(Some(path))),
            owner_uid: Arc::new(Mutex::new(Some(clean_uid.to_string()))),
            db_gen: Arc::new(AtomicU64::new(1)),
            deleted_ids: Arc::new(Mutex::new(deleted)),
            trashed_or_hidden_ids: Arc::new(Mutex::new(trashed_hidden)),
            fts_ready: Arc::new(AtomicBool::new(fts_ready)),
            partial_idx_ready: Arc::new(AtomicBool::new(partial_idx_ready)),
            fts_backfilling: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Account UID owning the current DB session (`None` when unbound or after `switch_to_empty`).
    pub fn current_owner_uid(&self) -> Option<String> {
        self.owner_uid
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|s| !s.trim().is_empty())
    }

    /// Current DB connection generation (monotonically incremented on every account switch / logout).
    pub fn current_db_gen(&self) -> u64 {
        self.db_gen.load(Ordering::Acquire)
    }

    /// Quick check whether the active DB still belongs to `expected_uid`.
    pub fn matches_owner(&self, expected_uid: &str) -> bool {
        !expected_uid.trim().is_empty()
            && self.current_owner_uid().as_deref() == Some(expected_uid.trim())
    }

    /// Run best-effort `PRAGMA optimize;` on the writer connection to refresh Query Planner statistics.
    pub fn run_pragma_optimize(&self) {
        if let Ok(conn) = self.lock() {
            let _ = conn.execute_batch("PRAGMA optimize;");
        }
    }

    /// Atomically switch the active SQLite connections to account `uid`'s isolated DB
    /// using the default OS Keyring entry `master_key_v1`.
    pub fn switch_account(&self, data_dir: &Path, uid: &str) -> Result<(), String> {
        self.switch_account_with_keyring_entry(data_dir, uid, MASTER_KEY_ENTRY)
    }

    /// Atomically switch the active SQLite connections to account `uid`'s isolated DB
    /// using an explicit OS Keyring `keyring_entry` (e.g. `master_key_v1` or `master_key_v1_<uid>`).
    pub fn switch_account_with_keyring_entry(
        &self,
        data_dir: &Path,
        uid: &str,
        keyring_entry: &str,
    ) -> Result<(), String> {
        let clean_uid = uid.trim();
        let db_key = resolve_account_db_key_for_entry(clean_uid, keyring_entry)?;
        self.switch_account_with_key_result(data_dir, clean_uid, Ok(db_key))
    }

    /// Atomically switch the active SQLite connections to account `uid`'s SQLCipher-encrypted DB
    /// using an explicit 32-byte `master_key` (enables deterministic encrypted tests without OS keyring).
    pub fn switch_account_with_master_key(
        &self,
        data_dir: &Path,
        uid: &str,
        master_key: &[u8; 32],
    ) -> Result<(), String> {
        let clean_uid = uid.trim();
        let db_key = vault::derive_db_key_hex(master_key, clean_uid);
        self.switch_account_with_key_result(data_dir, clean_uid, Ok(Some(db_key)))
    }

    pub(crate) fn switch_account_with_key_result(
        &self,
        data_dir: &Path,
        uid: &str,
        key_res: Result<Option<String>, String>,
    ) -> Result<(), String> {
        let clean_uid = uid.trim();
        let db_key = key_res?;
        let acct_dir = account_dir(data_dir, clean_uid)
            .ok_or_else(|| format!("invalid account uid: {uid}"))?;
        let target = acct_dir.join("zaly.db");

        let mut guard = self.lock()?;
        let mut rg = self
            .read_conn
            .lock()
            .map_err(|e| format!("db read lock: {e}"))?;
        let mut sg = self
            .search_conn
            .lock()
            .map_err(|e| format!("db search lock: {e}"))?;
        let mut pg = self
            .current_path
            .lock()
            .map_err(|e| format!("db path lock: {e}"))?;

        if pg.as_deref() == Some(target.as_path()) && target.exists() {
            if let Ok(mut og) = self.owner_uid.lock()
                && og.as_deref() != Some(clean_uid)
            {
                *og = Some(clean_uid.to_string());
                self.db_gen.fetch_add(1, Ordering::AcqRel);
            }
            return Ok(());
        }

        // Close all legacy SQLite handles before migrating the bundle / opening the new DB.
        *rg = None;
        *sg = None;
        let tmp_mem = rusqlite::Connection::open_in_memory()
            .map_err(|e| format!("failed to create temporary DB: {e}"))?;
        tmp_mem.set_prepared_statement_cache_capacity(64);
        let old_conn = std::mem::replace(&mut *guard, tmp_mem);
        drop(old_conn);
        *pg = None;
        if let Ok(mut og) = self.owner_uid.lock() {
            *og = None;
        }
        self.db_gen.fetch_add(1, Ordering::AcqRel);
        self.search_gen.fetch_add(1, Ordering::AcqRel);

        let path = match prepare_account_db_path(data_dir, clean_uid, db_key.as_deref()) {
            Ok(p) => p,
            Err(e) => {
                if let Some(k) = db_key {
                    vault::zeroize_string(k);
                }
                let _ = init_schema(&guard);
                return Err(e);
            }
        };
        let new_conn = match open_connection_at(&path, db_key.as_deref()) {
            Ok(c) => c,
            Err(e) => {
                if let Some(k) = db_key {
                    vault::zeroize_string(k);
                }
                let _ = init_schema(&guard);
                return Err(e);
            }
        };
        let _ = new_conn.execute(
            "INSERT INTO settings (key, value) VALUES ('account_uid', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![clean_uid],
        );
        let deleted = load_deleted_ids_from_conn(&new_conn);
        let trashed_hidden = load_trashed_or_hidden_from_conn(&new_conn);
        let fts_ready = load_fts_ready_from_conn(&new_conn);
        let partial_idx_ready = load_partial_idx_ready_from_conn(&new_conn);
        let new_rc = open_read_connection_at(&path, db_key.as_deref(), READ_CACHE_KIB);
        let new_sc = open_read_connection_at(&path, db_key.as_deref(), SEARCH_CACHE_KIB);
        if let Some(k) = db_key {
            vault::zeroize_string(k);
        }
        *guard = new_conn;
        *rg = new_rc;
        *sg = new_sc;
        *pg = Some(path);
        if let Ok(mut og) = self.owner_uid.lock() {
            *og = Some(clean_uid.to_string());
        }
        if let Ok(mut dg) = self.deleted_ids.lock() {
            *dg = deleted;
        }
        if let Ok(mut tg) = self.trashed_or_hidden_ids.lock() {
            *tg = trashed_hidden;
        }
        self.fts_ready.store(fts_ready, Ordering::Release);
        self.partial_idx_ready
            .store(partial_idx_ready, Ordering::Release);
        drop(guard);
        drop(rg);
        drop(sg);
        drop(pg);
        if !fts_ready || !partial_idx_ready {
            self.backfill_fts5_background();
        }
        Ok(())
    }

    /// Switch to an empty in-memory DB on logout so zero old account data remains readable.
    /// Acquires `conn`, `read_conn`, `search_conn`, and `current_path` atomically in the same
    /// lock order as `switch_account` so concurrent readers or logins cannot observe torn state.
    pub fn switch_to_empty(&self) -> Result<(), String> {
        let new_conn = rusqlite::Connection::open_in_memory()
            .map_err(|e| format!("failed to create empty DB: {e}"))?;
        new_conn.set_prepared_statement_cache_capacity(64);
        init_schema(&new_conn)?;

        let mut guard = self.lock()?;
        let mut rg = self
            .read_conn
            .lock()
            .map_err(|e| format!("db read lock: {e}"))?;
        let mut sg = self
            .search_conn
            .lock()
            .map_err(|e| format!("db search lock: {e}"))?;
        let mut pg = self
            .current_path
            .lock()
            .map_err(|e| format!("db path lock: {e}"))?;

        *rg = None;
        *sg = None;
        *pg = None;
        let old_conn = std::mem::replace(&mut *guard, new_conn);
        drop(old_conn);
        if let Ok(mut og) = self.owner_uid.lock() {
            *og = None;
        }
        self.db_gen.fetch_add(1, Ordering::AcqRel);
        self.search_gen.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut dg) = self.deleted_ids.lock() {
            dg.clear();
        }
        if let Ok(mut tg) = self.trashed_or_hidden_ids.lock() {
            tg.clear();
        }
        self.fts_ready.store(true, Ordering::Release);
        self.partial_idx_ready.store(true, Ordering::Release);
        Ok(())
    }

    /// Release SQLite cache/temp memory across the writer, reader, and search WAL connections.
    /// OS allocator trimming (`malloc_trim`) lives in `zaly-platform::memory`.
    pub fn shrink_memory(&self) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute_batch("PRAGMA shrink_memory;");
        }
        if let Ok(rg) = self.read_conn.lock()
            && let Some(rc) = rg.as_ref()
        {
            let _ = rc.execute_batch("PRAGMA shrink_memory;");
        }
        if let Ok(sg) = self.search_conn.lock()
            && let Some(sc) = sg.as_ref()
        {
            let _ = sc.execute_batch("PRAGMA shrink_memory;");
        }
    }

    /// Execute read-only queries on a dedicated read-only WAL connection (never waits on the writer).
    /// Falls back to the writer connection for the in-memory DB (`switch_to_empty`).
    pub fn with_read<T>(&self, f: impl FnOnce(&rusqlite::Connection) -> T) -> Result<T, String> {
        if let Ok(rg) = self.read_conn.lock()
            && let Some(rc) = rg.as_ref()
        {
            return Ok(f(rc));
        }
        let guard = self.lock()?;
        Ok(f(&guard))
    }

    /// Execute search queries on a WAL connection completely isolated from `read_conn`.
    pub(crate) fn with_search<T>(
        &self,
        f: impl FnOnce(&rusqlite::Connection) -> T,
    ) -> Result<T, String> {
        if let Ok(sg) = self.search_conn.lock()
            && let Some(sc) = sg.as_ref()
        {
            return Ok(f(sc));
        }
        self.with_read(f)
    }

    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, rusqlite::Connection>, String> {
        self.conn
            .lock()
            .map_err(|e| format!("SQLite mutex poisoned: {e}"))
    }
}
