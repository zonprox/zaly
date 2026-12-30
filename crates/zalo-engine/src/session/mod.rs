//! Session lifecycle, QR authentication, and encrypted session persistence.

pub mod accounts;
#[cfg(test)]
mod accounts_tests;
mod app_lock;
pub mod qr;
mod renew;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zalo_domain::events::{DomainEvent, SecurityWarningKind};
use zalo_domain::model::auth::{
    AccountProfileSummary, AccountProfileTarget, MAX_MULTI_ACCOUNTS, SessionStatus,
};
#[cfg(test)]
use zalo_domain::paths::MASTER_KEY_ENTRY;
use zalo_domain::ports::storage::StorageLifecyclePort;
use zalo_protocol::context::{PC_USER_AGENT, create_pc_context};
use zalo_rtc::RtcHost;
use zalo_storage::vault;

use crate::context::{EngineContext, SessionGuard};
pub use app_lock::is_valid_app_lock_pin;
pub use qr::QrStartInfo;

const SESSION_FILE: &str = "session.json";
pub(crate) const SEALED_BUNDLE_PREFIX: &str = "zaly-session-v2:";
pub(crate) const SESSION_EPOCH_KEY: &str = "session_epoch";
pub(crate) const LOGGED_OUT_EPOCH: &str = "logged_out";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct SessionFile {
    #[serde(default)]
    pub uid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encrypted_secrets: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imei: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cookies: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub service_map: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zpw_ws: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct SealedSessionBundle {
    pub secret_key: String,
    pub cookies: String,
    #[serde(default)]
    pub service_map: Value,
    #[serde(default)]
    pub zpw_ws: Vec<String>,
    #[serde(default)]
    pub imei: Option<String>,
    #[serde(default)]
    pub session_epoch: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub session_end_ts: Option<i64>,
    #[serde(default)]
    pub last_renew_at: Option<i64>,
}

pub fn session_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SESSION_FILE)
}

pub(crate) fn clear_legacy_secret() {
    vault::clear_legacy_keyring_secret();
}

pub(crate) fn read_session_at(path: &Path) -> Option<SessionFile> {
    let raw = std::fs::read(path).ok()?;
    match serde_json::from_slice::<SessionFile>(&raw) {
        Ok(s) if !s.uid.is_empty() => Some(s),
        Ok(_) => None,
        Err(e) => {
            tracing::warn!("[session] invalid {}: {e}", path.display());
            None
        }
    }
}

#[cfg(test)]
pub(crate) fn read_session(data_dir: &Path) -> Option<SessionFile> {
    read_session_at(&session_path(data_dir))
}

pub(crate) fn write_session_at(path: &Path, sess: &SessionFile) -> Result<(), String> {
    use std::io::Write as _;

    let parent = path
        .parent()
        .ok_or_else(|| format!("session path {} has no parent", path.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    vault::set_dir_mode_0700(parent);

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(SESSION_FILE);
    let tmp = parent.join(format!("{file_name}.tmp"));
    let raw = serde_json::to_vec_pretty(sess).map_err(|e| e.to_string())?;
    let mut opts = std::fs::OpenOptions::new();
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
    f.write_all(&raw)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("write {}: {e}", tmp.display()))?;
    drop(f);
    std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn write_session(data_dir: &Path, sess: &SessionFile) -> Result<(), String> {
    write_session_at(&session_path(data_dir), sess)
}

pub(crate) fn sanitize_zpw_ws(urls: &[String]) -> Vec<String> {
    urls.iter()
        .map(|s| s.trim().to_string())
        .filter(|s| {
            url::Url::parse(s).is_ok_and(|u| {
                u.scheme() == "wss"
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.host_str().is_some_and(crate::media::is_zalo_cookie_host)
            })
        })
        .collect()
}

pub(crate) fn sanitize_service_map(val: Value) -> Value {
    let filter_url = |s: &str| -> Option<Value> {
        let trimmed = s.trim();
        if zalo_protocol::http::endpoints::is_trusted_zalo_service_host(trimmed) {
            Some(Value::String(trimmed.to_string()))
        } else {
            None
        }
    };
    match val {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                match v {
                    Value::String(s) => {
                        if let Some(clean) = filter_url(&s) {
                            out.insert(k, clean);
                        }
                    }
                    Value::Array(arr) => {
                        let cleaned: Vec<Value> = arr
                            .into_iter()
                            .filter_map(|item| item.as_str().and_then(filter_url))
                            .collect();
                        if !cleaned.is_empty() {
                            out.insert(k, Value::Array(cleaned));
                        }
                    }
                    Value::Object(_) => {
                        let sub = sanitize_service_map(v);
                        if sub.as_object().is_some_and(|o| !o.is_empty()) {
                            out.insert(k, sub);
                        }
                    }
                    _ => {}
                }
            }
            Value::Object(out)
        }
        _ => Value::Null,
    }
}

pub(crate) fn seal_session_bundle(
    master_key: &[u8; 32],
    uid: &str,
    bundle: &SealedSessionBundle,
) -> Result<SessionFile, String> {
    let mut sanitized = bundle.clone();
    sanitized.service_map = sanitize_service_map(sanitized.service_map);
    sanitized.zpw_ws = sanitize_zpw_ws(&sanitized.zpw_ws);
    let json_payload = serde_json::to_string(&sanitized)
        .map_err(|e| format!("failed to serialize session bundle: {e}"))?;
    let wrapped = format!("{SEALED_BUNDLE_PREFIX}{json_payload}");
    let enc = vault::encrypt_session_secrets(master_key, uid, &wrapped, "")?;
    Ok(SessionFile {
        uid: uid.to_string(),
        encrypted_secrets: Some(enc),
        secret_key: None,
        imei: None,
        cookies: String::new(),
        service_map: Value::Null,
        zpw_ws: Vec::new(),
    })
}

pub(crate) fn unseal_session_file(
    master_key: &[u8; 32],
    sess: &SessionFile,
) -> Result<(SealedSessionBundle, bool), String> {
    let enc = sess
        .encrypted_secrets
        .as_deref()
        .ok_or_else(|| "session.json is missing encrypted_secrets".to_string())?;
    let (secret_or_bundle, legacy_cookies) =
        vault::decrypt_session_secrets(master_key, &sess.uid, enc)?;
    if let Some(json_str) = secret_or_bundle.strip_prefix(SEALED_BUNDLE_PREFIX) {
        let mut bundle: SealedSessionBundle = serde_json::from_str(json_str)
            .map_err(|e| format!("invalid sealed session bundle: {e}"))?;
        bundle.service_map = sanitize_service_map(bundle.service_map);
        bundle.zpw_ws = sanitize_zpw_ws(&bundle.zpw_ws);
        Ok((bundle, false))
    } else {
        let bundle = SealedSessionBundle {
            secret_key: secret_or_bundle,
            cookies: legacy_cookies,
            service_map: sanitize_service_map(sess.service_map.clone()),
            zpw_ws: sanitize_zpw_ws(&sess.zpw_ws),
            imei: sess.imei.clone(),
            session_epoch: String::new(),
            refresh_token: None,
            session_end_ts: None,
            last_renew_at: None,
        };
        Ok((bundle, true))
    }
}

pub(crate) fn new_session_epoch() -> Result<String, String> {
    let bytes = vault::random_bytes::<32>()?;
    Ok(vault::encode_hex(&bytes))
}

#[cfg(test)]
pub(crate) fn load_and_verify_session_with_warnings_blocking(
    data_dir: &Path,
    db: &zalo_storage::Db,
    master_key: Option<[u8; 32]>,
) -> (
    Option<(String, SealedSessionBundle)>,
    Vec<(SecurityWarningKind, String)>,
) {
    load_and_verify_session_with_warnings_blocking_at(
        data_dir,
        &session_path(data_dir),
        MASTER_KEY_ENTRY,
        db,
        master_key,
    )
}

pub(crate) fn load_and_verify_session_with_warnings_blocking_at(
    data_dir: &Path,
    sess_path: &Path,
    keyring_entry: &str,
    db: &zalo_storage::Db,
    master_key: Option<[u8; 32]>,
) -> (
    Option<(String, SealedSessionBundle)>,
    Vec<(SecurityWarningKind, String)>,
) {
    let mut warnings: Vec<(SecurityWarningKind, String)> = Vec::new();
    let Some(sess) = read_session_at(sess_path) else {
        return (None, warnings);
    };
    let was_unsealed_legacy = sess.encrypted_secrets.is_none();
    let (mut bundle, mut needs_reseal) = if sess.encrypted_secrets.is_some() {
        let Some(mk) = master_key else {
            return (None, warnings);
        };
        match unseal_session_file(&mk, &sess) {
            Ok((b, legacy_v1)) => (b, legacy_v1),
            Err(e) => {
                tracing::warn!("[session] {e}");
                return (None, warnings);
            }
        }
    } else {
        // Legacy unsealed keyring secret migration is strictly bound to an active account DB.
        if sess.secret_key.is_some() {
            tracing::warn!("[session] rejecting plaintext secret_key in session.json");
            warnings.push((
                SecurityWarningKind::LegacyUnencryptedSession,
                "rejected legacy plaintext secret_key in session.json".to_string(),
            ));
            return (None, warnings);
        }
        let Some(secret) = vault::load_legacy_keyring_secret() else {
            return (None, warnings);
        };
        if sess.cookies.is_empty() {
            return (None, warnings);
        }
        (
            SealedSessionBundle {
                secret_key: secret,
                cookies: sess.cookies.clone(),
                service_map: sanitize_service_map(sess.service_map.clone()),
                zpw_ws: sanitize_zpw_ws(&sess.zpw_ws),
                imei: sess.imei.clone(),
                session_epoch: String::new(),
                refresh_token: None,
                session_end_ts: None,
                last_renew_at: None,
            },
            true,
        )
    };

    if bundle.secret_key.is_empty() || bundle.cookies.is_empty() {
        return (None, warnings);
    }

    let switch_res = if let Some(ref mk) = master_key {
        db.switch_account_with_master_key(data_dir, &sess.uid, mk)
    } else {
        StorageLifecyclePort::switch_account_with_keyring_entry(
            db,
            data_dir,
            &sess.uid,
            keyring_entry,
        )
        .map_err(|e| e.to_string())
    };
    if let Err(e) = switch_res {
        tracing::error!("[session] failed to open per-account DB for session: {e}");
        return (None, warnings);
    }

    // For legacy unsealed keyring secrets, verify DB account_uid binding before accepting.
    if sess.encrypted_secrets.is_none()
        && db.setting("account_uid").as_deref() != Some(sess.uid.as_str())
    {
        let _ = db.switch_to_empty();
        return (None, warnings);
    }

    let db_epoch = db.setting(SESSION_EPOCH_KEY);
    if db_epoch.as_deref() == Some(LOGGED_OUT_EPOCH) {
        tracing::warn!("[session] rejecting replayed pre-logout session.json");
        let _ = db.switch_to_empty();
        return (None, warnings);
    }
    if !bundle.session_epoch.is_empty() {
        if db_epoch.as_deref() != Some(bundle.session_epoch.as_str()) {
            tracing::warn!("[session] rejecting session.json due to session_epoch mismatch");
            let _ = db.switch_to_empty();
            return (None, warnings);
        }
    } else if db_epoch.is_some() {
        tracing::warn!(
            "[session] rejecting empty-epoch v1 session.json because DB already tracks session_epoch"
        );
        let _ = db.switch_to_empty();
        return (None, warnings);
    } else if master_key.is_some() {
        let Ok(epoch) = new_session_epoch() else {
            let _ = db.switch_to_empty();
            return (None, warnings);
        };
        bundle.session_epoch = epoch.clone();
        db.set_setting(SESSION_EPOCH_KEY, &epoch);
        needs_reseal = true;
    } else {
        let _ = db.switch_to_empty();
        return (None, warnings);
    }

    let mut reseal_err: Option<String> = None;
    if needs_reseal && !bundle.session_epoch.is_empty() {
        if let Some(mk) = master_key {
            match seal_session_bundle(&mk, &sess.uid, &bundle) {
                Ok(sealed_file) => {
                    if let Err(e) = write_session_at(sess_path, &sealed_file) {
                        tracing::warn!("[session] failed to write migrated session.json: {e}");
                        reseal_err = Some(format!("failed to write migrated session.json: {e}"));
                    } else {
                        clear_legacy_secret();
                        tracing::info!(
                            "[session] upgraded session.json to v2 AES-256-GCM envelope encryption"
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!("[session] failed to seal migrated session bundle: {e}");
                    reseal_err = Some(format!("failed to seal migrated session bundle: {e}"));
                }
            }
        } else {
            reseal_err = Some("master key unavailable for legacy session migration".to_string());
        }
    }

    if let Some(err_detail) = reseal_err {
        warnings.push((SecurityWarningKind::LegacyUnencryptedSession, err_detail));
    } else if was_unsealed_legacy {
        warnings.push((
            SecurityWarningKind::LegacyUnencryptedSession,
            "restored legacy unsealed session and upgraded to sealed envelope encryption"
                .to_string(),
        ));
    }

    (Some((sess.uid, bundle)), warnings)
}

#[cfg(test)]
pub(crate) fn load_and_verify_session_blocking(
    data_dir: &Path,
    db: &zalo_storage::Db,
    master_key: Option<[u8; 32]>,
) -> Option<(String, SealedSessionBundle)> {
    load_and_verify_session_with_warnings_blocking(data_dir, db, master_key).0
}

/// Typed service managing authentication, QR login, session restore, validation, and logout.
#[derive(Clone)]
pub struct SessionService {
    pub(crate) ctx: Arc<EngineContext>,
}

impl SessionService {
    pub fn new(ctx: Arc<EngineContext>) -> Self {
        Self { ctx }
    }

    pub fn profile_target(&self) -> &AccountProfileTarget {
        &self.ctx.profile_target
    }

    pub fn registered_accounts(&self) -> Vec<AccountProfileSummary> {
        accounts::list_accounts(&self.ctx.data_dir)
    }

    pub fn primary_account_uid(&self) -> Option<String> {
        accounts::read_accounts_registry(&self.ctx.data_dir).primary_uid
    }

    pub fn can_add_account(&self) -> bool {
        self.registered_accounts().len() < MAX_MULTI_ACCOUNTS
    }

    pub fn update_account_profile(&self, uid: &str, display_name: &str, avatar: &str) {
        accounts::update_account_profile_metadata(&self.ctx.data_dir, uid, display_name, avatar);
    }

    pub fn active_keyring_entry(&self) -> Option<String> {
        self.ctx
            .active_keyring_entry
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    pub async fn qr_cancel(&self) -> Result<(), String> {
        self.ctx.set_cancel(true);
        Ok(())
    }

    pub async fn qr_start(&self) -> Result<QrStartInfo, String> {
        qr::qr_start(&self.ctx).await
    }

    /// Restore and validate the persisted session (fast local read, async remote validation).
    pub async fn session_status(&self) -> SessionStatus {
        {
            let ram_uid = {
                let Ok(g) = EngineContext::lock(&self.ctx.ctx) else {
                    return SessionStatus::default();
                };
                match (g.uid.clone(), g.secret_key.clone()) {
                    (Some(uid), Some(secret)) if !uid.is_empty() && !secret.is_empty() => Some(uid),
                    _ => None,
                }
            };
            if let Some(uid) = ram_uid {
                let cookies_ok = EngineContext::lock(&self.ctx.cookies)
                    .map(|c| !c.is_empty())
                    .unwrap_or(false);
                if cookies_ok {
                    crate::realtime::start(Arc::clone(&self.ctx));
                    return SessionStatus {
                        logged_in: true,
                        uid: Some(uid),
                        expired: false,
                    };
                }
            }
        }

        let prev_uid = self
            .ctx
            .current_uid()
            .or_else(|| self.ctx.db.current_owner_uid());
        let data_dir = self.ctx.data_dir.clone();
        let profile_target = self.ctx.profile_target.clone();
        let target = tokio::task::spawn_blocking({
            let d = data_dir.clone();
            move || accounts::resolve_target_account(&d, &profile_target)
        })
        .await
        .ok()
        .and_then(|r| r.ok())
        .flatten();
        let Some((next_uid, keyring_entry)) = target else {
            return SessionStatus::default();
        };

        // Tear down any prior live WS, sync, or active call BEFORE DB account cutover.
        if prev_uid.as_deref() != Some(next_uid.as_str()) {
            self.teardown_active_subsystems();
            self.ctx.bump_session_gen();
            self.ctx.reset_account_caches();
        }

        let db = self.ctx.db.clone();
        let entry_bg = keyring_entry.clone();
        let uid_bg = next_uid.clone();
        let (loaded, warnings) = tokio::task::spawn_blocking(move || {
            let Some(sess_path) =
                accounts::find_existing_session_path(&data_dir, &uid_bg, &entry_bg)
            else {
                return (None, Vec::new());
            };
            let mk = vault::refresh_master_key_from_keyring_for_entry(&entry_bg).ok();
            load_and_verify_session_with_warnings_blocking_at(
                &data_dir, &sess_path, &entry_bg, &db, mk,
            )
        })
        .await
        .unwrap_or_default();

        for (kind, detail) in warnings {
            self.ctx.emit(DomainEvent::SecurityWarning { kind, detail });
        }

        let Some((uid, bundle)) = loaded else {
            return SessionStatus::default();
        };

        self.ctx.set_active_keyring_entry(Some(keyring_entry));
        {
            let mut g = match EngineContext::lock(&self.ctx.ctx) {
                Ok(c) => c,
                Err(_) => return SessionStatus::default(),
            };
            g.uid = Some(uid.clone());
            g.secret_key = Some(bundle.secret_key);
            if bundle.imei.is_some() {
                g.imei = bundle.imei;
            }
        }
        if let Ok(mut c) = EngineContext::lock(&self.ctx.cookies) {
            *c = bundle.cookies.clone();
        }
        if let Ok(mut sm) = EngineContext::lock(&self.ctx.service_map) {
            *sm = bundle.service_map;
        }
        if let Ok(mut ws) = EngineContext::lock(&self.ctx.zpw_ws) {
            *ws = bundle.zpw_ws;
        }
        if let Ok(mut rs) = self.ctx.renewal_state.lock() {
            rs.refresh_token = bundle.refresh_token;
            rs.session_end_ts = bundle.session_end_ts;
            rs.last_renew_at = bundle.last_renew_at;
        }
        self.ctx.webqr_jar.seed_cookie_string(&bundle.cookies);

        let guard = self.ctx.session_guard();
        crate::realtime::start(Arc::clone(&self.ctx));
        renew::spawn_renewal_loop(Arc::clone(&self.ctx));
        let svc_bg = self.clone();
        tokio::spawn(async move {
            if matches!(svc_bg.validate_session_for_guard(&guard).await, Some(false)) {
                svc_bg.force_logout_if_guard(&guard);
            }
        });
        SessionStatus {
            logged_in: true,
            uid: Some(uid),
            expired: false,
        }
    }

    fn teardown_active_subsystems(&self) {
        self.ctx.sync.request_cancel();
        self.ctx.stop_live();
        crate::sync::reset_state(&self.ctx);
        let _ = zalo_rtc::one_to_one::hangup(&self.ctx.call);
        zalo_rtc::group::force_stop(self.ctx.as_ref(), &self.ctx.group);
        if let Some(inc) = self.ctx.call.incoming() {
            let host: Arc<dyn RtcHost> = Arc::new(self.ctx.as_ref().clone());
            zalo_rtc::one_to_one::decline(&host, &self.ctx.call, inc.call_id);
        }
    }

    pub(crate) async fn validate_session_for_guard(&self, guard: &SessionGuard) -> Option<bool> {
        if !self.ctx.check_session_guard(guard) {
            return None;
        }
        let res = self.validate_session().await;
        if !self.ctx.check_session_guard(guard) {
            return None;
        }
        res
    }

    pub(crate) async fn validate_session(&self) -> Option<bool> {
        let (secret, cookies, imei, uid) = {
            let g = EngineContext::lock(&self.ctx.ctx).ok()?;
            let secret = g.secret_key.clone()?;
            let imei = g.imei.clone().unwrap_or_default();
            let uid = g.uid.clone().unwrap_or_default();
            let cookies = EngineContext::lock(&self.ctx.cookies).ok()?.clone();
            (secret, cookies, imei, uid)
        };
        if cookies.is_empty() {
            return Some(false);
        }
        let mut ctx = create_pc_context(None);
        ctx.uid = Some(uid);
        ctx.secret_key = Some(secret.clone());
        ctx.imei = Some(imei.clone());
        ctx.user_agent = Some(PC_USER_AGENT.into());
        let params = json!({"threadIdLocalMsgId": "{}", "imei": imei});
        let fut = zalo_protocol::http::pc_get_with_cookies(
            &ctx,
            &secret,
            "https://tt-convers-wpa.chat.zalo.me",
            "/api/preloadconvers/get-last-msgs",
            &params,
            Some(&cookies),
        );
        match tokio::time::timeout(Duration::from_secs(6), fut).await {
            Ok(Ok(_)) => Some(true),
            Ok(Err(zalo_protocol::error::ZaloApiError::Coded { code: 600, .. })) => Some(false),
            Ok(Err(zalo_protocol::error::ZaloApiError::Http(e)))
                if e.status().is_some_and(|s| matches!(s.as_u16(), 401 | 403)) =>
            {
                Some(false)
            }
            Ok(Err(zalo_protocol::error::ZaloApiError::Message(msg)))
                if msg.contains("HTTP 401") || msg.contains("HTTP 403") =>
            {
                Some(false)
            }
            _ => None,
        }
    }

    pub(crate) fn force_logout_if_guard(&self, guard: &SessionGuard) {
        if !self.ctx.check_session_guard(guard) {
            return;
        }
        self.force_logout();
    }

    pub(crate) fn force_logout(&self) {
        let uid = self
            .ctx
            .current_uid()
            .or_else(|| self.ctx.db.current_owner_uid());
        let active_entry = uid
            .as_deref()
            .map(|u| self.ctx.active_keyring_entry_or_default(u));
        let expected_db_gen = self.ctx.db.current_db_gen();
        self.ctx.sync.request_cancel();
        self.ctx.bump_session_gen();
        self.ctx.set_cancel(true);
        self.ctx.next_qr_generation();
        let _ = zalo_rtc::one_to_one::hangup(&self.ctx.call);
        zalo_rtc::group::force_stop(self.ctx.as_ref(), &self.ctx.group);
        crate::sync::reset_state(&self.ctx);
        self.ctx.stop_live();
        let _ = self.ctx.clear_session_state();
        self.ctx.set_active_keyring_entry(None);
        if self.ctx.db.current_db_gen() == expected_db_gen {
            if self.ctx.db.current_owner_uid().is_some() {
                self.ctx.db.set_setting(SESSION_EPOCH_KEY, LOGGED_OUT_EPOCH);
            }
            let _ = self.ctx.db.switch_to_empty();
        }
        vault::clear_cached_master_key(active_entry.as_deref());
        if let Some(ref u) = uid {
            let _ = accounts::remove_account(&self.ctx.data_dir, u);
        }
        if let Err(e) = accounts::remove_account_session_files(
            &self.ctx.data_dir,
            uid.as_deref(),
            active_entry.as_deref(),
            &self.ctx.profile_target,
        ) {
            tracing::warn!("[session] failed to remove session.json: {e}");
            self.ctx.emit(DomainEvent::SecurityWarning {
                kind: SecurityWarningKind::LogoutWipeIncomplete,
                detail: e,
            });
        }
        clear_legacy_secret();
        self.ctx.emit(DomainEvent::SessionExpired);
    }

    async fn logout_server_parts(parts: crate::context::SessionParts) {
        let payload = json!({"imei": parts.imei});
        let _ = zalo_protocol::http::pc_post(
            &parts.ctx,
            &parts.secret,
            "https://wpa.chat.zalo.me",
            "/api/v2/login/logOut",
            &payload,
            Some(&parts.cookies),
        )
        .await;
    }

    /// Log out of the current session; when `wipe == true`, delete the active account's DB, files, thumbnails, and logs.
    pub async fn logout(&self, wipe: bool) -> Result<(), String> {
        let uid = self
            .ctx
            .current_uid()
            .or_else(|| self.ctx.db.current_owner_uid());
        let active_entry = uid
            .as_deref()
            .map(|u| self.ctx.active_keyring_entry_or_default(u));
        let profile_target = self.ctx.profile_target.clone();
        let acct_dir = self.ctx.try_account_data_dir().ok();
        let data_dir = self.ctx.data_dir.clone();
        let logout_parts = self.ctx.session_parts().ok();
        let expected_db_gen = self.ctx.db.current_db_gen();

        // Cancel background sync, realtime WS, and calls and clear local session state
        // BEFORE awaiting remote HTTP logOut so an offline/early exit leaves zero local secrets.
        self.ctx.sync.request_cancel();
        self.ctx.bump_session_gen();
        self.ctx.set_cancel(true);
        self.ctx.next_qr_generation();
        self.ctx.stop_live();
        crate::sync::reset_state(&self.ctx);
        let _ = zalo_rtc::one_to_one::hangup(&self.ctx.call);
        zalo_rtc::group::force_stop(self.ctx.as_ref(), &self.ctx.group);
        self.ctx.clear_session_state()?;
        self.ctx.set_active_keyring_entry(None);
        let teardown_gen = self.ctx.current_session_gen();

        let db = self.ctx.db.clone();
        let ctx_cleanup = Arc::clone(&self.ctx);
        let (cleanup_res, wipe_warnings) = tokio::task::spawn_blocking(move || {
            let mut wipe_warnings: Vec<String> = Vec::new();
            fn record_fs_err(
                wipe_warnings: &mut Vec<String>,
                label: &str,
                res: std::io::Result<()>,
            ) {
                if let Err(e) = res
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    wipe_warnings.push(format!("{label}: {e}"));
                }
            }

            if let Some(ref ad) = acct_dir {
                let voice_dir = ad.join("thumbs").join("zaly-voice");
                record_fs_err(
                    &mut wipe_warnings,
                    "remove zaly-voice",
                    std::fs::remove_dir_all(&voice_dir),
                );
            }
            if db.current_db_gen() == expected_db_gen {
                if wipe && let Err(e) = db.wipe_all() {
                    wipe_warnings.push(format!("wipe_all: {e}"));
                    let _ = db.switch_to_empty();
                    return (Err(e), wipe_warnings);
                } else if !wipe && db.current_owner_uid().is_some() {
                    db.set_setting(SESSION_EPOCH_KEY, LOGGED_OUT_EPOCH);
                }
                if let Err(e) = db.switch_to_empty() {
                    wipe_warnings.push(format!("switch_to_empty: {e}"));
                }
            }
            vault::clear_cached_master_key(active_entry.as_deref());
            let removed_outcome =
                uid.as_deref()
                    .and_then(|u| match accounts::remove_account(&data_dir, u) {
                        Ok(out) => Some(out),
                        Err(e) => {
                            wipe_warnings.push(format!("remove account registry: {e}"));
                            None
                        }
                    });
            if wipe
                && let Some(ref out) = removed_outcome
                && let Some(ref entry) = out.removed_keyring_entry
                && accounts::should_delete_keyring_entry_on_logout(wipe, entry, out)
                && let Err(e) = vault::delete_master_key_for_entry(entry)
            {
                #[cfg(not(test))]
                wipe_warnings.push(format!("delete keyring entry {entry}: {e}"));
                #[cfg(test)]
                let _ = e;
            }
            if wipe {
                let wipe_shared_root = removed_outcome
                    .as_ref()
                    .is_none_or(|o| o.remaining_count == 0);
                let accounts_root = data_dir.join("accounts");
                if let Some(ref ad) = acct_dir
                    && *ad != data_dir
                    && ad.starts_with(&accounts_root)
                {
                    record_fs_err(
                        &mut wipe_warnings,
                        "remove account dir",
                        std::fs::remove_dir_all(ad),
                    );
                }
                let cleanup_files = [
                    "sync.log",
                    "sync.log.1",
                    "sync_errors.log",
                    "sync_errors.log.1",
                    "ws.log",
                    "call.log",
                    "group.log",
                    "app.log",
                    "ui.log",
                    "zalo-relay-debug.log",
                    "zaly-packs.json",
                    "media_rotations.json",
                    "shell-settings.json",
                ];
                let cleanup_dirs = ["rich_cache", "rich-cache", "pasted"];
                for name in cleanup_files {
                    if let Some(ref ad) = acct_dir {
                        record_fs_err(
                            &mut wipe_warnings,
                            name,
                            std::fs::remove_file(ad.join(name)),
                        );
                    }
                    if wipe_shared_root {
                        record_fs_err(
                            &mut wipe_warnings,
                            name,
                            std::fs::remove_file(data_dir.join(name)),
                        );
                    }
                }
                for cache_dir in cleanup_dirs {
                    if let Some(ref ad) = acct_dir {
                        record_fs_err(
                            &mut wipe_warnings,
                            cache_dir,
                            std::fs::remove_dir_all(ad.join(cache_dir)),
                        );
                    }
                    if wipe_shared_root {
                        record_fs_err(
                            &mut wipe_warnings,
                            cache_dir,
                            std::fs::remove_dir_all(data_dir.join(cache_dir)),
                        );
                    }
                }
                if wipe_shared_root && let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
                    for entry in entries.flatten() {
                        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                            continue;
                        };
                        let p = entry.path();
                        if name.starts_with("zaly-paste-") {
                            let res = if p.is_dir() {
                                std::fs::remove_dir_all(&p)
                            } else {
                                std::fs::remove_file(&p)
                            };
                            record_fs_err(&mut wipe_warnings, &name, res);
                        } else if name.starts_with("zaly-private-")
                            && p.is_dir()
                            && let Ok(sub_entries) = std::fs::read_dir(&p)
                        {
                            for sub in sub_entries.flatten() {
                                if let Some(sub_name) = sub.file_name().to_str()
                                    && sub_name.starts_with("zaly-paste-")
                                {
                                    let sp = sub.path();
                                    let res = if sp.is_dir() {
                                        std::fs::remove_dir_all(&sp)
                                    } else {
                                        std::fs::remove_file(&sp)
                                    };
                                    record_fs_err(&mut wipe_warnings, sub_name, res);
                                }
                            }
                        }
                    }
                }
            }
            if ctx_cleanup.current_session_gen() == teardown_gen {
                if let Err(msg) = accounts::remove_account_session_files(
                    &data_dir,
                    uid.as_deref(),
                    active_entry.as_deref(),
                    &profile_target,
                ) {
                    wipe_warnings.push(msg.clone());
                    return (Err(msg), wipe_warnings);
                }
                clear_legacy_secret();
            }
            (Ok(()), wipe_warnings)
        })
        .await
        .map_err(|e| format!("logout cleanup join: {e}"))?;

        if !wipe_warnings.is_empty() {
            self.ctx.emit(DomainEvent::SecurityWarning {
                kind: SecurityWarningKind::LogoutWipeIncomplete,
                detail: wipe_warnings.join("; "),
            });
        }
        cleanup_res?;

        if let Some(parts) = logout_parts {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                Self::logout_server_parts(parts),
            )
            .await;
        }

        self.ctx.emit(DomainEvent::LoggedOut { wiped: wipe });
        Ok(())
    }
}
