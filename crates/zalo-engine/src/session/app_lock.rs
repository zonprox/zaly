//! Screen-lock passcode (App Lock) management with serialized `SessionGuard` binding,
//! atomic single-key PHC storage, read-back verification, and escalating lockout.

use std::sync::Arc;

use zalo_storage::vault;

use super::SessionService;
use crate::context::{EngineContext, SessionGuard};

const APP_LOCK_PIN_SALT_KEY: &str = "app_lock_pin_salt";
const APP_LOCK_PIN_HASH_KEY: &str = "app_lock_pin_hash";
const APP_LOCK_LOCKED_KEY: &str = "app_lock_locked";
const APP_LOCK_FAILED_ATTEMPTS_KEY: &str = "app_lock_failed_attempts";
const APP_LOCK_LOCKOUT_UNTIL_KEY: &str = "app_lock_lockout_until";
const MAX_PERSISTED_LOCKOUT_SECS: u64 = 300;
const PASSCODE_LOCKOUT_THRESHOLD: u8 = 5;

/// Returns `true` when `pin` is an ASCII numeric passcode of 4, 6, or 8 digits.
pub fn is_valid_app_lock_pin(pin: &str) -> bool {
    matches!(pin.len(), 4 | 6 | 8) && pin.bytes().all(|b| b.is_ascii_digit())
}

fn now_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn escalating_cooldown_secs(failed_attempts: u8) -> u64 {
    if failed_attempts < PASSCODE_LOCKOUT_THRESHOLD {
        return 0;
    }
    let shift = u32::from(failed_attempts.saturating_sub(PASSCODE_LOCKOUT_THRESHOLD)).min(4);
    (30u64.saturating_mul(1u64 << shift)).min(MAX_PERSISTED_LOCKOUT_SECS)
}

fn write_setting_checked(db: &zalo_storage::Db, key: &str, value: &str) -> Result<(), String> {
    db.set_setting(key, value);
    match db.setting(key) {
        Some(actual) if actual == value => Ok(()),
        Some(_) => Err(format!("failed to persist setting {key}")),
        None if value.is_empty() => Ok(()),
        None => Err(format!("failed to persist setting {key}")),
    }
}

fn has_pin_configured(db: &zalo_storage::Db) -> bool {
    let hash = db.setting(APP_LOCK_PIN_HASH_KEY).unwrap_or_default();
    let hash_t = hash.trim();
    if hash_t.is_empty() {
        return false;
    }
    if hash_t.starts_with("$argon2id$") {
        return true;
    }
    let salt = db.setting(APP_LOCK_PIN_SALT_KEY).unwrap_or_default();
    !salt.trim().is_empty()
}

fn write_phc_pin_atomic(
    ctx: &EngineContext,
    guard: &SessionGuard,
    pin: &str,
) -> Result<(), String> {
    if !ctx.check_session_guard(guard) || ctx.db.current_owner_uid().is_none() {
        return Err("no active account session".to_string());
    }
    let (salt, hash) = vault::hash_pin_argon2id(pin)?;
    if !ctx.check_session_guard(guard) || ctx.db.current_owner_uid().is_none() {
        return Err("session changed while hashing passcode".to_string());
    }
    // Write salt first (informational for PHC), then atomically commit the self-contained
    // PHC `$argon2id$...` hash so a crash/error between writes cannot create a torn pair.
    write_setting_checked(&ctx.db, APP_LOCK_PIN_SALT_KEY, &salt)?;
    write_setting_checked(&ctx.db, APP_LOCK_PIN_HASH_KEY, &hash)?;
    Ok(())
}

fn verify_pin_locked(ctx: &EngineContext, guard: &SessionGuard, pin: &str) -> bool {
    if !ctx.check_session_guard(guard) || ctx.db.current_owner_uid().is_none() {
        return false;
    }
    if !has_pin_configured(&ctx.db) {
        return false;
    }
    let now_secs = now_epoch_secs();
    let lockout_until = ctx
        .db
        .setting(APP_LOCK_LOCKOUT_UNTIL_KEY)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    if lockout_until > now_secs {
        return false;
    }
    let salt = ctx.db.setting(APP_LOCK_PIN_SALT_KEY).unwrap_or_default();
    let hash = ctx.db.setting(APP_LOCK_PIN_HASH_KEY).unwrap_or_default();
    let (matched, needs_upgrade) = vault::verify_pin_hash(&salt, &hash, pin);
    if !ctx.check_session_guard(guard) || ctx.db.current_owner_uid().is_none() {
        return false;
    }
    if matched {
        ctx.db.set_setting(APP_LOCK_FAILED_ATTEMPTS_KEY, "0");
        ctx.db.set_setting(APP_LOCK_LOCKOUT_UNTIL_KEY, "");
        if needs_upgrade
            && let Ok((new_salt, new_hash)) = vault::hash_pin_argon2id(pin)
            && ctx.check_session_guard(guard)
        {
            let _ = write_setting_checked(&ctx.db, APP_LOCK_PIN_SALT_KEY, &new_salt);
            let _ = write_setting_checked(&ctx.db, APP_LOCK_PIN_HASH_KEY, &new_hash);
        }
        true
    } else {
        let attempts = ctx
            .db
            .setting(APP_LOCK_FAILED_ATTEMPTS_KEY)
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(0)
            .saturating_add(1);
        let cooldown = escalating_cooldown_secs(attempts);
        ctx.db
            .set_setting(APP_LOCK_FAILED_ATTEMPTS_KEY, &attempts.to_string());
        if cooldown > 0 {
            let until = now_epoch_secs().saturating_add(cooldown);
            ctx.db
                .set_setting(APP_LOCK_LOCKOUT_UNTIL_KEY, &until.to_string());
        }
        false
    }
}

impl SessionService {
    /// Returns `true` when the active account has an Argon2id screen-lock passcode configured.
    pub fn has_app_lock_pin(&self) -> bool {
        if self.ctx.db.current_owner_uid().is_none() {
            return false;
        }
        has_pin_configured(&self.ctx.db)
    }

    /// Returns `(configured, locked, failed_attempts, remaining_lockout_secs)` from SQLCipher.
    pub fn app_lock_state(&self) -> (bool, bool, u8, u64) {
        if !self.has_app_lock_pin() {
            return (false, false, 0, 0);
        }
        let locked = self
            .ctx
            .db
            .setting(APP_LOCK_LOCKED_KEY)
            .as_deref()
            .map(|v| v == "1")
            .unwrap_or(false);
        let failed_attempts = self
            .ctx
            .db
            .setting(APP_LOCK_FAILED_ATTEMPTS_KEY)
            .and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(0);
        let now_secs = now_epoch_secs();
        let remaining = self
            .ctx
            .db
            .setting(APP_LOCK_LOCKOUT_UNTIL_KEY)
            .and_then(|v| v.parse::<u64>().ok())
            .map(|until| {
                until
                    .saturating_sub(now_secs)
                    .min(MAX_PERSISTED_LOCKOUT_SECS)
            })
            .unwrap_or(0);
        (true, locked, failed_attempts, remaining)
    }

    /// Persist active screen-lock engagement in SQLCipher so app restarts cannot bypass lock.
    pub fn set_app_lock_locked(&self, locked: bool) {
        if self.ctx.db.current_owner_uid().is_none() {
            return;
        }
        self.ctx
            .db
            .set_setting(APP_LOCK_LOCKED_KEY, if locked { "1" } else { "0" });
    }

    /// Persist failed passcode attempt counter and lockout deadline in SQLCipher.
    pub fn set_app_lock_lockout(&self, failed_attempts: u8, lockout_secs: u64) {
        if self.ctx.db.current_owner_uid().is_none() {
            return;
        }
        self.ctx
            .db
            .set_setting(APP_LOCK_FAILED_ATTEMPTS_KEY, &failed_attempts.to_string());
        if lockout_secs > 0 {
            let now_secs = now_epoch_secs();
            let until = now_secs.saturating_add(lockout_secs.min(MAX_PERSISTED_LOCKOUT_SECS));
            self.ctx
                .db
                .set_setting(APP_LOCK_LOCKOUT_UNTIL_KEY, &until.to_string());
        } else {
            self.ctx.db.set_setting(APP_LOCK_LOCKOUT_UNTIL_KEY, "");
        }
    }

    /// Configure an initial 4, 6, or 8-digit screen-lock passcode hashed with Argon2id inside SQLCipher `zaly.db`.
    /// Rejects overwriting an already configured passcode (use `change_app_lock_pin` instead).
    pub async fn set_app_lock_pin(&self, pin: String) -> Result<(), String> {
        let pin = pin.trim().to_string();
        if !is_valid_app_lock_pin(&pin) {
            return Err("screen lock passcode must be 4, 6, or 8 digits".to_string());
        }
        let _pin_guard = self.ctx.pin_lock.lock().await;
        let guard = self.ctx.session_guard();
        let ctx = Arc::clone(&self.ctx);
        tokio::task::spawn_blocking(move || {
            if !ctx.check_session_guard(&guard) || ctx.db.current_owner_uid().is_none() {
                return Err("no active account session".to_string());
            }
            if has_pin_configured(&ctx.db) {
                return Err("screen lock passcode is already configured".to_string());
            }
            write_phc_pin_atomic(&ctx, &guard, &pin)
        })
        .await
        .map_err(|e| format!("set app lock pin join: {e}"))?
    }

    /// Verify a 4, 6, or 8-digit screen-lock passcode against the encrypted SQLCipher Argon2id hash,
    /// enforcing persisted escalating lockout across concurrent and sequential attempts.
    pub async fn verify_app_lock_pin(&self, pin: String) -> bool {
        let pin = pin.trim().to_string();
        if !is_valid_app_lock_pin(&pin) {
            return false;
        }
        let _pin_guard = self.ctx.pin_lock.lock().await;
        let guard = self.ctx.session_guard();
        let ctx = Arc::clone(&self.ctx);
        tokio::task::spawn_blocking(move || verify_pin_locked(&ctx, &guard, &pin))
            .await
            .unwrap_or(false)
    }

    /// Change an existing screen-lock passcode after verifying the current 4, 6, or 8-digit PIN
    /// under serialized lock + `SessionGuard`.
    pub async fn change_app_lock_pin(
        &self,
        current_pin: String,
        new_pin: String,
    ) -> Result<(), String> {
        let current_pin = current_pin.trim().to_string();
        let new_pin = new_pin.trim().to_string();
        if !is_valid_app_lock_pin(&new_pin) {
            return Err("new screen lock passcode must be 4, 6, or 8 digits".to_string());
        }
        if !is_valid_app_lock_pin(&current_pin) {
            return Err("current screen lock passcode is incorrect".to_string());
        }
        let _pin_guard = self.ctx.pin_lock.lock().await;
        let guard = self.ctx.session_guard();
        let ctx = Arc::clone(&self.ctx);
        tokio::task::spawn_blocking(move || {
            if !verify_pin_locked(&ctx, &guard, &current_pin) {
                return Err("current screen lock passcode is incorrect".to_string());
            }
            write_phc_pin_atomic(&ctx, &guard, &new_pin)
        })
        .await
        .map_err(|e| format!("change app lock pin join: {e}"))?
    }

    /// Remove the screen-lock passcode after verifying the current PIN (fail-closed)
    /// under serialized lock + `SessionGuard`.
    pub async fn clear_app_lock_pin(&self, current_pin: String) -> Result<(), String> {
        let current_pin = current_pin.trim().to_string();
        if !is_valid_app_lock_pin(&current_pin) {
            return Err("current screen lock passcode is incorrect".to_string());
        }
        let _pin_guard = self.ctx.pin_lock.lock().await;
        let guard = self.ctx.session_guard();
        let ctx = Arc::clone(&self.ctx);
        tokio::task::spawn_blocking(move || {
            if !verify_pin_locked(&ctx, &guard, &current_pin) {
                return Err("current screen lock passcode is incorrect".to_string());
            }
            if !ctx.check_session_guard(&guard) || ctx.db.current_owner_uid().is_none() {
                return Err("no active account session".to_string());
            }
            // Clear the hash verifier first so a partial failure never leaves a stale hash.
            write_setting_checked(&ctx.db, APP_LOCK_PIN_HASH_KEY, "")?;
            write_setting_checked(&ctx.db, APP_LOCK_PIN_SALT_KEY, "")?;
            ctx.db.set_setting(APP_LOCK_LOCKED_KEY, "");
            ctx.db.set_setting(APP_LOCK_FAILED_ATTEMPTS_KEY, "");
            ctx.db.set_setting(APP_LOCK_LOCKOUT_UNTIL_KEY, "");
            Ok(())
        })
        .await
        .map_err(|e| format!("clear app lock pin join: {e}"))?
    }
}
