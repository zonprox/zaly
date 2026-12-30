//! Multi-account startup UID resolution and single-instance lock rebinding helpers.

use std::path::Path;
use std::sync::{Arc, Mutex};

use tokio::sync::mpsc::UnboundedSender;
use zalo_domain::events::{DomainEvent, SystemEvent};
use zalo_domain::model::auth::AccountProfileTarget;
use zaly_platform::single_instance::{
    SingleInstanceGuard, lock_path_for_profile, try_activate_profile,
};

fn read_saved_session_uid_from_file(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let uid = v.get("uid").and_then(|x| x.as_str())?.trim();
    let cookies = v
        .get("cookies")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    let enc = v
        .get("encrypted_secrets")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    if uid.is_empty() || (cookies.is_empty() && enc.is_empty()) {
        return None;
    }
    zalo_domain::paths::validate_account_uid(uid).map(str::to_string)
}

pub(crate) fn resolve_startup_primary_uid(data_dir: &Path) -> Option<String> {
    if let Some(uid) = read_saved_session_uid_from_file(&zalo_domain::paths::session_path(data_dir))
    {
        return Some(uid);
    }
    let raw = std::fs::read_to_string(zalo_domain::paths::accounts_registry_path(data_dir)).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let (explicit_primary, entries_val) = if let Some(arr) = val.as_array() {
        (None, arr.as_slice())
    } else {
        let obj = val.as_object()?;
        let p = obj
            .get("primary_uid")
            .and_then(|v| v.as_str())
            .and_then(zalo_domain::paths::validate_account_uid)
            .map(str::to_string);
        let arr = obj
            .get("accounts")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        (p, arr)
    };

    let mut accounts: Vec<(String, String, i64)> = entries_val
        .iter()
        .filter_map(|item| {
            let uid = item
                .get("uid")
                .and_then(|v| v.as_str())
                .and_then(zalo_domain::paths::validate_account_uid)?
                .to_string();
            let keyring_entry = item
                .get("keyring_entry")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let last_active_ms = item
                .get("last_active_ms")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            Some((uid, keyring_entry, last_active_ms))
        })
        .collect();

    let primary = explicit_primary
        .filter(|u| accounts.iter().any(|(id, _, _)| id == u))
        .or_else(|| {
            accounts
                .iter()
                .find(|(_, ke, _)| ke == zalo_domain::paths::MASTER_KEY_ENTRY)
                .map(|(id, _, _)| id.clone())
        });
    if let Some(ref p_uid) = primary
        && let Some(p) = zalo_domain::paths::account_session_path(data_dir, p_uid)
        && read_saved_session_uid_from_file(&p).is_some()
    {
        return Some(p_uid.clone());
    }
    accounts.sort_by_key(|(_, _, ts)| std::cmp::Reverse(*ts));
    for (uid, _, _) in accounts {
        if let Some(p) = zalo_domain::paths::account_session_path(data_dir, &uid)
            && read_saved_session_uid_from_file(&p).is_some()
        {
            return Some(uid);
        }
    }
    None
}

pub(crate) fn rebind_instance_guard_for_profile(
    data_dir: &Path,
    target: &AccountProfileTarget,
    guard_slot: &Mutex<Option<SingleInstanceGuard>>,
    events_tx: &UnboundedSender<DomainEvent>,
) -> bool {
    let desired_lock = lock_path_for_profile(data_dir, target);
    let Ok(mut slot) = guard_slot.lock() else {
        return true;
    };
    if slot.as_ref().is_some_and(|g| g.lock_path() == desired_lock) {
        return true;
    }
    // Drop current lock before probing so PrimaryOrDefault (<data_dir>/zaly.instance) never
    // probes its own socket via `try_activate_profile`.
    *slot = None;
    if let Some(uid) = target.account_uid()
        && try_activate_profile(data_dir, uid)
    {
        tracing::info!(
            uid = %uid,
            "[boot] resolved already-running account; focused existing instance"
        );
        return false;
    }
    let tx_act = events_tx.clone();
    let tx_lnk = events_tx.clone();
    match SingleInstanceGuard::acquire_for_profile(
        data_dir,
        target,
        Arc::new(move || {
            let _ = tx_act.send(DomainEvent::System(SystemEvent::ShowMainWindow));
        }),
        Some(Arc::new(move |url| {
            let _ = tx_lnk.send(DomainEvent::System(SystemEvent::OpenGroupInvite { url }));
        })),
    ) {
        Ok(Some(new_guard)) => {
            *slot = Some(new_guard);
            true
        }
        Ok(None) => false,
        Err(err) => {
            tracing::warn!(
                "[boot] failed rebinding instance lock to {}: {err}",
                desired_lock.display()
            );
            true
        }
    }
}
