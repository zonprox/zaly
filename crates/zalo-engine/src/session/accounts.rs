//! Thread/process-safe multi-account profile registry (`<data_dir>/accounts.json`),
//! advisory file locking (`<data_dir>/accounts.lock`), atomic write + CAS verification,
//! legacy single-account migration, and profile-scoped session path resolution.

use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use zalo_domain::model::auth::{AccountProfileSummary, AccountProfileTarget, MAX_MULTI_ACCOUNTS};
use zalo_domain::paths::{
    MASTER_KEY_ENTRY, account_session_path, accounts_lock_path, accounts_registry_path,
    session_path, validate_account_uid,
};

use super::read_session_at;

/// Persisted multi-account registry stored at `<data_dir>/accounts.json` (non-secret metadata only).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountsRegistry {
    #[serde(default)]
    pub primary_uid: Option<String>,
    #[serde(default)]
    pub accounts: Vec<AccountProfileSummary>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AccountsRegistryWire {
    List(Vec<AccountProfileSummary>),
    Object {
        #[serde(default)]
        primary_uid: Option<String>,
        #[serde(default)]
        accounts: Vec<AccountProfileSummary>,
    },
}

/// Outcome returned when removing an account from `<data_dir>/accounts.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RemovedAccountOutcome {
    pub removed: Option<AccountProfileSummary>,
    pub removed_keyring_entry: Option<String>,
    pub remaining_uses_master_key_v1: bool,
    pub remaining_uses_removed_entry: bool,
    pub remaining_count: usize,
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Resolve the OS keyring entry name for `uid` (`"master_key_v1"` for primary/legacy,
/// `"master_key_v1_<uid>"` for newly added secondary accounts).
pub fn account_keyring_entry(uid: &str, is_primary: bool) -> Result<String, String> {
    let clean = validate_account_uid(uid).ok_or_else(|| format!("invalid account uid: {uid}"))?;
    if is_primary {
        Ok(MASTER_KEY_ENTRY.to_string())
    } else {
        zalo_domain::paths::account_keyring_entry(clean)
            .ok_or_else(|| format!("invalid account uid: {uid}"))
    }
}

/// Canonical session file path for `uid` given its `keyring_entry`.
///
/// Primary/legacy accounts (`master_key_v1`) keep `<data_dir>/session.json` for seamless
/// backward compatibility; secondary accounts (`master_key_v1_<uid>`) use
/// `<data_dir>/accounts/<uid>/session.json`.
pub fn session_path_for_account(
    data_dir: &Path,
    uid: &str,
    keyring_entry: &str,
) -> Result<PathBuf, String> {
    let clean = validate_account_uid(uid).ok_or_else(|| format!("invalid account uid: {uid}"))?;
    if keyring_entry.trim() == MASTER_KEY_ENTRY {
        Ok(session_path(data_dir))
    } else {
        account_session_path(data_dir, clean).ok_or_else(|| format!("invalid account uid: {uid}"))
    }
}

/// Locate an existing session file on disk matching `uid` (respecting `keyring_entry` priority).
pub(crate) fn find_existing_session_path(
    data_dir: &Path,
    uid: &str,
    keyring_entry: &str,
) -> Option<PathBuf> {
    let clean = validate_account_uid(uid)?;
    let root_path = session_path(data_dir);
    let acct_path = account_session_path(data_dir, clean);

    let root_matches = || {
        read_session_at(&root_path)
            .is_some_and(|s| s.uid.trim() == clean)
            .then(|| root_path.clone())
    };
    let acct_matches = || {
        acct_path
            .as_ref()
            .filter(|p| read_session_at(p).is_some_and(|s| s.uid.trim() == clean))
            .cloned()
    };

    if keyring_entry.trim() == MASTER_KEY_ENTRY {
        root_matches().or_else(acct_matches)
    } else {
        acct_matches().or_else(root_matches)
    }
}

fn open_lock_file(data_dir: &Path) -> Result<File, String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("create data dir {}: {e}", data_dir.display()))?;
    let lock_path = accounts_lock_path(data_dir);
    let mut opts = OpenOptions::new();
    opts.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(&lock_path)
        .map_err(|e| format!("open {}: {e}", lock_path.display()))
}

/// Serialize `<data_dir>/accounts.json` operations across threads and processes via
/// advisory exclusive locking on `<data_dir>/accounts.lock`.
pub(crate) fn with_accounts_lock<T>(
    data_dir: &Path,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let lock_file = open_lock_file(data_dir)?;
    lock_file
        .lock()
        .map_err(|e| format!("lock accounts.lock: {e}"))?;
    let res = f();
    let _ = lock_file.unlock();
    res
}

fn normalize_registry(
    raw_primary: Option<String>,
    raw_accounts: Vec<AccountProfileSummary>,
) -> AccountsRegistry {
    let mut accounts: Vec<AccountProfileSummary> = Vec::with_capacity(raw_accounts.len());
    for mut item in raw_accounts {
        let Some(clean_uid) = validate_account_uid(&item.uid).map(str::to_string) else {
            continue;
        };
        item.uid = clean_uid;
        if item.keyring_entry.trim().is_empty() {
            item.keyring_entry = zalo_domain::paths::account_keyring_entry(&item.uid)
                .unwrap_or_else(|| MASTER_KEY_ENTRY.to_string());
        } else {
            item.keyring_entry = item.keyring_entry.trim().to_string();
        }
        if let Some(existing) = accounts.iter_mut().find(|a| a.uid == item.uid) {
            if !item.display_name.trim().is_empty() {
                existing.display_name = item.display_name;
            }
            if !item.avatar.trim().is_empty() {
                existing.avatar = item.avatar;
            }
            if item.last_active_ms > existing.last_active_ms {
                existing.last_active_ms = item.last_active_ms;
            }
        } else if accounts.len() < MAX_MULTI_ACCOUNTS {
            accounts.push(item);
        }
    }

    let primary_uid = raw_primary
        .and_then(|u| validate_account_uid(&u).map(str::to_string))
        .filter(|u| accounts.iter().any(|a| a.uid == *u))
        .or_else(|| {
            accounts
                .iter()
                .find(|a| a.keyring_entry == MASTER_KEY_ENTRY)
                .map(|a| a.uid.clone())
        })
        .or_else(|| {
            accounts
                .iter()
                .max_by_key(|a| a.last_active_ms)
                .map(|a| a.uid.clone())
        });

    AccountsRegistry {
        primary_uid,
        accounts,
    }
}

fn read_accounts_registry_unlocked(data_dir: &Path) -> AccountsRegistry {
    let path = accounts_registry_path(data_dir);
    let Ok(raw) = std::fs::read(&path) else {
        return AccountsRegistry::default();
    };
    match serde_json::from_slice::<AccountsRegistryWire>(&raw) {
        Ok(AccountsRegistryWire::List(accounts)) => normalize_registry(None, accounts),
        Ok(AccountsRegistryWire::Object {
            primary_uid,
            accounts,
        }) => normalize_registry(primary_uid, accounts),
        Err(e) => {
            tracing::warn!("[accounts] invalid accounts.json: {e}");
            AccountsRegistry::default()
        }
    }
}

fn write_accounts_registry_atomic_cas(
    data_dir: &Path,
    reg: &AccountsRegistry,
) -> Result<(), String> {
    let normalized = normalize_registry(reg.primary_uid.clone(), reg.accounts.clone());
    if normalized.accounts.len() > MAX_MULTI_ACCOUNTS {
        return Err(format!(
            "cannot store more than {MAX_MULTI_ACCOUNTS} accounts"
        ));
    }
    let path = accounts_registry_path(data_dir);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = data_dir.join(format!("accounts.json.tmp.{}.{nonce}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(&normalized).map_err(|e| e.to_string())?;

    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&tmp)
        .map_err(|e| format!("open {}: {e}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Ok(md) = f.metadata() {
            let mut p = md.permissions();
            if p.mode() & 0o777 != 0o600 {
                p.set_mode(0o600);
                let _ = f.set_permissions(p);
            }
        }
    }
    f.write_all(&bytes)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("write {}: {e}", tmp.display()))?;
    drop(f);
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("rename {}: {e}", path.display()));
    }

    // CAS re-read verification: confirm persisted UIDs & primary match what we wrote.
    let reread = read_accounts_registry_unlocked(data_dir);
    if reread.accounts.len() != normalized.accounts.len()
        || reread.primary_uid != normalized.primary_uid
        || !normalized
            .accounts
            .iter()
            .all(|a| reread.accounts.iter().any(|r| r.uid == a.uid))
    {
        return Err("CAS verification failed while updating accounts.json".into());
    }
    Ok(())
}

/// Read the multi-account registry under advisory lock.
pub fn read_accounts_registry(data_dir: &Path) -> AccountsRegistry {
    with_accounts_lock(data_dir, || Ok(read_accounts_registry_unlocked(data_dir)))
        .unwrap_or_else(|_| read_accounts_registry_unlocked(data_dir))
}

/// List registered account profiles from `<data_dir>/accounts.json`.
pub fn list_accounts(data_dir: &Path) -> Vec<AccountProfileSummary> {
    read_accounts_registry(data_dir).accounts
}

/// Determine the OS keyring entry to use when authenticating `uid` for `profile`.
pub(crate) fn resolve_keyring_entry_for_login(
    data_dir: &Path,
    uid: &str,
    profile: &AccountProfileTarget,
) -> Result<String, String> {
    let clean = validate_account_uid(uid).ok_or_else(|| format!("invalid account uid: {uid}"))?;
    with_accounts_lock(data_dir, || {
        let reg = read_accounts_registry_unlocked(data_dir);
        if let Some(existing) = reg.accounts.iter().find(|a| a.uid == clean) {
            return Ok(existing.keyring_entry.clone());
        }
        if reg.accounts.len() >= MAX_MULTI_ACCOUNTS {
            return Err(format!(
                "maximum of {MAX_MULTI_ACCOUNTS} accounts reached; sign out an account first"
            ));
        }
        let legacy_matches =
            read_session_at(&session_path(data_dir)).is_some_and(|s| s.uid.trim() == clean);
        let is_primary = legacy_matches
            || (matches!(profile, AccountProfileTarget::PrimaryOrDefault)
                && reg.accounts.is_empty());
        account_keyring_entry(clean, is_primary)
    })
}

/// Register or update an account in `<data_dir>/accounts.json` under `<data_dir>/accounts.lock`
/// enforcing `MAX_MULTI_ACCOUNTS = 3` and CAS re-read verification.
pub fn register_or_update_account(
    data_dir: &Path,
    summary: AccountProfileSummary,
    make_primary_if_empty: bool,
) -> Result<AccountProfileSummary, String> {
    let clean = validate_account_uid(&summary.uid)
        .ok_or_else(|| format!("invalid account uid: {}", summary.uid))?
        .to_string();

    with_accounts_lock(data_dir, || {
        let mut reg = read_accounts_registry_unlocked(data_dir);
        let ts = if summary.last_active_ms > 0 {
            summary.last_active_ms
        } else {
            now_millis()
        };

        let result_entry = if let Some(existing) = reg.accounts.iter_mut().find(|a| a.uid == clean)
        {
            if !summary.display_name.trim().is_empty() {
                existing.display_name = summary.display_name.trim().to_string();
            }
            if !summary.avatar.trim().is_empty() {
                existing.avatar = summary.avatar.trim().to_string();
            }
            if !summary.keyring_entry.trim().is_empty() && existing.keyring_entry.trim().is_empty()
            {
                existing.keyring_entry = summary.keyring_entry.trim().to_string();
            }
            existing.last_active_ms = existing.last_active_ms.max(ts);
            existing.clone()
        } else {
            if reg.accounts.len() >= MAX_MULTI_ACCOUNTS {
                return Err(format!(
                    "maximum of {MAX_MULTI_ACCOUNTS} accounts reached; sign out an account first"
                ));
            }
            let keyring_entry = if !summary.keyring_entry.trim().is_empty() {
                summary.keyring_entry.trim().to_string()
            } else {
                account_keyring_entry(&clean, make_primary_if_empty && reg.accounts.is_empty())?
            };
            let entry = AccountProfileSummary {
                uid: clean.clone(),
                display_name: summary.display_name.trim().to_string(),
                avatar: summary.avatar.trim().to_string(),
                keyring_entry,
                last_active_ms: ts,
            };
            if reg.primary_uid.is_none()
                && (make_primary_if_empty || entry.keyring_entry == MASTER_KEY_ENTRY)
            {
                reg.primary_uid = Some(clean);
            }
            reg.accounts.push(entry.clone());
            entry
        };

        write_accounts_registry_atomic_cas(data_dir, &reg)?;
        Ok(result_entry)
    })
}

/// Non-destructively mirror a legacy single-account `<data_dir>/session.json` into
/// `<data_dir>/accounts.json` with `keyring_entry = "master_key_v1"`.
pub fn migrate_legacy_primary_if_needed(data_dir: &Path) -> Option<AccountProfileSummary> {
    let sess = read_session_at(&session_path(data_dir))?;
    let has_creds = !sess.cookies.trim().is_empty()
        || sess
            .encrypted_secrets
            .as_deref()
            .is_some_and(|e| !e.trim().is_empty());
    if !has_creds {
        return None;
    }
    let clean_uid = validate_account_uid(&sess.uid)?.to_string();

    with_accounts_lock(data_dir, || {
        let mut reg = read_accounts_registry_unlocked(data_dir);
        if let Some(existing) = reg.accounts.iter().find(|a| a.uid == clean_uid).cloned() {
            if reg.primary_uid.is_none() {
                reg.primary_uid = Some(clean_uid.clone());
                write_accounts_registry_atomic_cas(data_dir, &reg)?;
            }
            return Ok(Some(existing));
        }
        if reg.accounts.len() >= MAX_MULTI_ACCOUNTS {
            return Ok(None);
        }
        let summary = AccountProfileSummary {
            uid: clean_uid.clone(),
            display_name: String::new(),
            avatar: String::new(),
            keyring_entry: MASTER_KEY_ENTRY.to_string(),
            last_active_ms: now_millis(),
        };
        reg.accounts.push(summary.clone());
        if reg.primary_uid.is_none() {
            reg.primary_uid = Some(clean_uid);
        }
        write_accounts_registry_atomic_cas(data_dir, &reg)?;
        Ok(Some(summary))
    })
    .ok()
    .flatten()
}

/// Update non-secret display metadata (`display_name`, `avatar`, `last_active_ms`) for an
/// already-registered account in `accounts.json`.
pub(crate) fn update_account_profile_metadata(
    data_dir: &Path,
    uid: &str,
    display_name: &str,
    avatar: &str,
) {
    let Some(clean) = validate_account_uid(uid).map(str::to_string) else {
        return;
    };
    let name = display_name.trim().to_string();
    let av = avatar.trim().to_string();
    let _ = with_accounts_lock(data_dir, || {
        let mut reg = read_accounts_registry_unlocked(data_dir);
        if let Some(existing) = reg.accounts.iter_mut().find(|a| a.uid == clean) {
            let mut changed = false;
            if !name.is_empty() && existing.display_name != name {
                existing.display_name = name;
                changed = true;
            }
            if !av.is_empty() && existing.avatar != av {
                existing.avatar = av;
                changed = true;
            }
            let now = now_millis();
            if now > existing.last_active_ms {
                existing.last_active_ms = now;
                changed = true;
            }
            if changed {
                write_accounts_registry_atomic_cas(data_dir, &reg)?;
            }
        }
        Ok(())
    });
}

/// Remove `uid` from `<data_dir>/accounts.json` under `<data_dir>/accounts.lock` and report
/// whether any remaining account still references `master_key_v1` or the removed keyring entry.
pub(crate) fn remove_account(data_dir: &Path, uid: &str) -> Result<RemovedAccountOutcome, String> {
    let clean = validate_account_uid(uid).ok_or_else(|| format!("invalid account uid: {uid}"))?;
    with_accounts_lock(data_dir, || {
        let mut reg = read_accounts_registry_unlocked(data_dir);
        let pos = reg.accounts.iter().position(|a| a.uid == clean);
        let removed = pos.map(|idx| reg.accounts.remove(idx));

        if removed.is_some() {
            if reg.primary_uid.as_deref() == Some(clean) {
                reg.primary_uid = reg
                    .accounts
                    .iter()
                    .find(|a| a.keyring_entry == MASTER_KEY_ENTRY)
                    .or_else(|| reg.accounts.iter().max_by_key(|a| a.last_active_ms))
                    .map(|a| a.uid.clone());
            }
            write_accounts_registry_atomic_cas(data_dir, &reg)?;
        }

        let removed_keyring_entry = removed
            .as_ref()
            .map(|a| a.keyring_entry.trim().to_string())
            .filter(|k| !k.is_empty());
        let remaining_uses_master_key_v1 = reg
            .accounts
            .iter()
            .any(|a| a.keyring_entry == MASTER_KEY_ENTRY);
        let remaining_uses_removed_entry = removed_keyring_entry
            .as_ref()
            .is_some_and(|ke| reg.accounts.iter().any(|a| a.keyring_entry == *ke));

        Ok(RemovedAccountOutcome {
            removed,
            removed_keyring_entry,
            remaining_uses_master_key_v1,
            remaining_uses_removed_entry,
            remaining_count: reg.accounts.len(),
        })
    })
}

/// Resolve the `(uid, keyring_entry)` target for startup or session restore under `profile`.
///
/// - [`AccountProfileTarget::AddAccountStaging`]: skips `<data_dir>/session.json` and returns `Ok(None)`.
/// - [`AccountProfileTarget::Account`]: validates `uid` and checks for its session on disk.
/// - [`AccountProfileTarget::PrimaryOrDefault`]: checks legacy `<data_dir>/session.json` (migrating it
///   into `accounts.json` with `master_key_v1`), else `primary_uid`, else the most recently active
///   remaining account in `accounts.json` that has a persisted session file.
pub(crate) fn resolve_target_account(
    data_dir: &Path,
    profile: &AccountProfileTarget,
) -> Result<Option<(String, String)>, String> {
    match profile {
        AccountProfileTarget::AddAccountStaging => Ok(None),
        AccountProfileTarget::Account(raw_uid) => {
            let clean = validate_account_uid(raw_uid)
                .ok_or_else(|| format!("invalid account uid: {raw_uid}"))?;
            let reg = read_accounts_registry(data_dir);
            let entry = reg
                .accounts
                .iter()
                .find(|a| a.uid == clean)
                .map(|a| a.keyring_entry.clone())
                .unwrap_or_else(|| {
                    if read_session_at(&session_path(data_dir))
                        .is_some_and(|s| s.uid.trim() == clean)
                    {
                        MASTER_KEY_ENTRY.to_string()
                    } else {
                        zalo_domain::paths::account_keyring_entry(clean)
                            .unwrap_or_else(|| MASTER_KEY_ENTRY.to_string())
                    }
                });
            if find_existing_session_path(data_dir, clean, &entry).is_some() {
                Ok(Some((clean.to_string(), entry)))
            } else {
                Ok(None)
            }
        }
        AccountProfileTarget::PrimaryOrDefault => {
            if let Some(migrated) = migrate_legacy_primary_if_needed(data_dir) {
                return Ok(Some((migrated.uid, migrated.keyring_entry)));
            }
            let reg = read_accounts_registry(data_dir);
            let mut candidates: Vec<AccountProfileSummary> = Vec::with_capacity(reg.accounts.len());
            if let Some(ref primary) = reg.primary_uid
                && let Some(p) = reg.accounts.iter().find(|a| a.uid == *primary)
            {
                candidates.push(p.clone());
            }
            let mut rest: Vec<AccountProfileSummary> = reg
                .accounts
                .into_iter()
                .filter(|a| reg.primary_uid.as_deref() != Some(a.uid.as_str()))
                .collect();
            rest.sort_by_key(|a| std::cmp::Reverse(a.last_active_ms));
            candidates.extend(rest);

            for acct in candidates {
                if find_existing_session_path(data_dir, &acct.uid, &acct.keyring_entry).is_some() {
                    return Ok(Some((acct.uid, acct.keyring_entry)));
                }
            }
            Ok(None)
        }
    }
}

/// Return `true` when signing out should delete the account's OS Keyring entry.
/// Never deletes `MASTER_KEY_ENTRY` (`"master_key_v1"`) or an entry still referenced by another account.
pub(crate) fn should_delete_keyring_entry_on_logout(
    wipe: bool,
    entry: &str,
    outcome: &RemovedAccountOutcome,
) -> bool {
    wipe && entry != MASTER_KEY_ENTRY && !outcome.remaining_uses_removed_entry
}

/// Remove the signed-out account's `session.json` (and legacy root `session.json` only when it
/// belongs to that account, never clobbering another account's primary session file).
pub(crate) fn remove_account_session_files(
    data_dir: &Path,
    uid: Option<&str>,
    active_entry: Option<&str>,
    profile_target: &AccountProfileTarget,
) -> Result<(), String> {
    if let Some(u) = uid
        && let Some(acct_sess) = account_session_path(data_dir, u)
    {
        match std::fs::remove_file(&acct_sess) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("remove {}: {e}", acct_sess.display())),
        }
    }
    let root_sess = session_path(data_dir);
    if std::fs::symlink_metadata(&root_sess).is_ok() {
        let should_remove_root = match read_session_at(&root_sess) {
            Some(s) => uid.is_some_and(|u| s.uid.trim() == u.trim()),
            None => {
                active_entry == Some(MASTER_KEY_ENTRY)
                    || matches!(profile_target, AccountProfileTarget::PrimaryOrDefault)
            }
        };
        if should_remove_root {
            match std::fs::remove_file(&root_sess) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("remove session.json: {e}")),
            }
        }
    }
    Ok(())
}
