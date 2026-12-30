//! Proactive session renewal scheduler (`zpw_kt` + `POST {aext}/api/exta/rnw`).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use zalo_protocol::auth::renew::{RenewOutcome, renew_session};
use zalo_storage::vault;

use crate::context::{EngineContext, SessionGuard, SessionRenewalState};
use crate::session::{
    SESSION_EPOCH_KEY, SealedSessionBundle, seal_session_bundle, write_session_at,
};

const RENEW_POLL_INTERVAL: Duration = Duration::from_secs(30 * 60);
const RENEW_MIN_AGE_SECS: i64 = 20 * 3600;
const RENEW_EXPIRY_WINDOW_SECS: i64 = 36 * 3600;
const RENEW_EXPIRY_COOLDOWN_SECS: i64 = 3600;

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Returns `true` when the active session should attempt proactive renewal via `/api/exta/rnw`.
pub(crate) fn should_renew_session(
    now_secs: i64,
    last_renew_at: Option<i64>,
    session_end_ts: Option<i64>,
) -> bool {
    if last_renew_at.is_none_or(|t| now_secs.saturating_sub(t) >= RENEW_MIN_AGE_SECS) {
        return true;
    }
    session_end_ts.is_some_and(|end| end.saturating_sub(now_secs) < RENEW_EXPIRY_WINDOW_SECS)
        && last_renew_at.is_none_or(|t| now_secs.saturating_sub(t) >= RENEW_EXPIRY_COOLDOWN_SECS)
}

/// Replaces an existing `key=...` entry in a semicolon-delimited Cookie header, or appends it.
pub(crate) fn upsert_cookie_kv(cookies: &str, key: &str, value: &str) -> String {
    let target_key = key.trim();
    let clean_val = value.trim();
    if target_key.is_empty() {
        return cookies.trim().to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    let mut replaced = false;
    for segment in cookies.split(';') {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((k, _)) = trimmed.split_once('=')
            && k.trim() == target_key
        {
            if !replaced {
                parts.push(format!("{target_key}={clean_val}"));
                replaced = true;
            }
            continue;
        }
        parts.push(trimmed.to_string());
    }
    if !replaced {
        parts.push(format!("{target_key}={clean_val}"));
    }
    parts.join("; ")
}

/// Spawns a background renewal loop for the current session, superseding any prior loop.
pub(crate) fn spawn_renewal_loop(ctx: Arc<EngineContext>) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let my_gen = ctx.renewal_gen.fetch_add(1, Ordering::SeqCst) + 1;
    let guard = ctx.session_guard();
    handle.spawn(async move {
        if ctx.renewal_gen.load(Ordering::SeqCst) != my_gen || !ctx.check_session_guard(&guard) {
            return;
        }
        maybe_renew_once(&ctx, &guard).await;
        loop {
            tokio::time::sleep(RENEW_POLL_INTERVAL).await;
            if ctx.renewal_gen.load(Ordering::SeqCst) != my_gen || !ctx.check_session_guard(&guard)
            {
                return;
            }
            maybe_renew_once(&ctx, &guard).await;
        }
    });
}

async fn maybe_renew_once(ctx: &Arc<EngineContext>, guard: &SessionGuard) {
    if !ctx.check_session_guard(guard) {
        return;
    }
    let state = ctx
        .renewal_state
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let Some(refresh_token) = state
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return;
    };
    let now_secs = now_unix_secs();
    if !should_renew_session(now_secs, state.last_renew_at, state.session_end_ts) {
        return;
    }
    let Ok(parts) = ctx.session_parts() else {
        return;
    };
    let smap = ctx.service_map_value();
    let outcome = renew_session(&parts.ctx, &smap, &refresh_token, &parts.cookies).await;
    if !ctx.check_session_guard(guard) {
        return;
    }
    match &outcome {
        RenewOutcome::NoToken => return,
        RenewOutcome::TransientError(err) => {
            tracing::debug!("[session] proactive renew transient error: {err}");
            return;
        }
        RenewOutcome::Rejected { code, message } if *code != 266 => {
            tracing::warn!("[session] proactive renew rejected code={code}: {message}");
            return;
        }
        RenewOutcome::Renewed { .. } | RenewOutcome::Rejected { .. } => {}
    }

    let entry = ctx.active_keyring_entry_or_default(&parts.uid);
    let sess_path = ctx.session_path();
    let mk = tokio::task::spawn_blocking(move || {
        vault::refresh_master_key_from_keyring_for_entry(&entry)
    })
    .await
    .ok()
    .and_then(|r| r.ok());
    let Some(master_key) = mk else {
        tracing::warn!("[session] keyring unavailable while persisting renewed session");
        return;
    };
    if let Err(e) =
        apply_renew_outcome_with_key(ctx, guard, outcome, &master_key, &sess_path, now_secs)
    {
        tracing::warn!("[session] failed to apply renewal outcome: {e}");
    }
}

pub(crate) fn apply_renew_outcome_with_key(
    ctx: &EngineContext,
    guard: &SessionGuard,
    outcome: RenewOutcome,
    master_key: &[u8; 32],
    sess_path: &Path,
    now_secs: i64,
) -> Result<(), String> {
    if !ctx.check_session_guard(guard) {
        return Err("session guard invalidated".into());
    }
    let parts = ctx.session_parts()?;
    let service_map = ctx.service_map_value();
    let zpw_ws = EngineContext::lock(&ctx.zpw_ws)?.clone();
    let session_epoch = ctx.db.setting(SESSION_EPOCH_KEY).unwrap_or_default();

    let (next_cookies, next_state) = match outcome {
        RenewOutcome::Renewed {
            zpw_sek,
            refresh_token: next_kt,
            session_end_ts: next_end,
        } => {
            let updated_cookies = upsert_cookie_kv(&parts.cookies, "zpw_sek", &zpw_sek);
            *EngineContext::lock(&ctx.cookies)? = updated_cookies.clone();
            ctx.webqr_jar.seed_cookie_string(&updated_cookies);

            let mut rs = EngineContext::lock(&ctx.renewal_state)?;
            let rotated_token = next_kt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| rs.refresh_token.clone());
            let next_end_ts = next_end.or(rs.session_end_ts);
            *rs = SessionRenewalState {
                refresh_token: rotated_token,
                session_end_ts: next_end_ts,
                last_renew_at: Some(now_secs),
            };
            (updated_cookies, rs.clone())
        }
        RenewOutcome::Rejected { code: 266, .. } => {
            tracing::warn!(
                "[session] exta/rnw rejected with code=266; clearing refresh_token while keeping live session"
            );
            let mut rs = EngineContext::lock(&ctx.renewal_state)?;
            rs.refresh_token = None;
            (parts.cookies, rs.clone())
        }
        _ => return Ok(()),
    };

    if session_epoch.is_empty() {
        return Ok(());
    }

    let bundle = SealedSessionBundle {
        secret_key: parts.secret,
        cookies: next_cookies,
        service_map,
        zpw_ws,
        imei: Some(parts.imei),
        session_epoch,
        refresh_token: next_state.refresh_token,
        session_end_ts: next_state.session_end_ts,
        last_renew_at: next_state.last_renew_at,
    };
    let sealed = seal_session_bundle(master_key, &parts.uid, &bundle)?;
    write_session_at(sess_path, &sealed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{
        SESSION_EPOCH_KEY, SealedSessionBundle, qr::activate_qr_session_with_key, read_session_at,
        seal_session_bundle, unseal_session_file,
    };
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;
    use zalo_protocol::auth::qr::LoggedSession;

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let p = std::env::temp_dir().join(format!("zalo-renew-{tag}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn should_renew_session_boundaries() {
        let now = 1_800_000_000i64;
        // Never renewed -> always renew.
        assert!(should_renew_session(now, None, None));
        assert!(should_renew_session(now, None, Some(now + 100 * 3600)));

        // Renewed 19h59m59s ago, expiry far away -> false.
        assert!(!should_renew_session(
            now,
            Some(now - (20 * 3600 - 1)),
            Some(now + 48 * 3600)
        ));
        // Renewed exactly 20h ago -> true.
        assert!(should_renew_session(
            now,
            Some(now - 20 * 3600),
            Some(now + 48 * 3600)
        ));

        // Near expiry (< 36h remaining): cooldown is 1h.
        assert!(!should_renew_session(
            now,
            Some(now - 3599),
            Some(now + 36 * 3600 - 1)
        ));
        assert!(should_renew_session(
            now,
            Some(now - 3600),
            Some(now + 36 * 3600 - 1)
        ));
        // At exact 36h remaining threshold (< 36h is false), falls back to 20h rule.
        assert!(!should_renew_session(
            now,
            Some(now - 3600),
            Some(now + 36 * 3600)
        ));
    }

    #[test]
    fn upsert_cookie_kv_replaces_and_inserts() {
        assert_eq!(
            upsert_cookie_kv("zpw_sek=old; zpw_uid=123", "zpw_sek", "new_sek"),
            "zpw_sek=new_sek; zpw_uid=123"
        );
        assert_eq!(
            upsert_cookie_kv("foo=bar; zpw_sek=old; baz=1", "zpw_sek", "fresh"),
            "foo=bar; zpw_sek=fresh; baz=1"
        );
        assert_eq!(
            upsert_cookie_kv("foo=bar;", "zpw_sek", "added"),
            "foo=bar; zpw_sek=added"
        );
        assert_eq!(upsert_cookie_kv("", "zpw_sek", "only"), "zpw_sek=only");
    }

    #[test]
    fn sealed_session_bundle_backwards_compatible_deserialization() {
        let mk = [0x31u8; 32];
        let legacy_v2_json = json!({
            "secret_key": "sk-legacy",
            "cookies": "zpw_sek=abc",
            "service_map": {"chat": ["https://wpa.chat.zalo.me"]},
            "zpw_ws": ["wss://chat.zalo.me"],
            "imei": "imei-legacy",
            "session_epoch": "epoch-1"
        })
        .to_string();
        let wrapped = format!("{}{legacy_v2_json}", crate::session::SEALED_BUNDLE_PREFIX);
        let enc = zalo_storage::vault::encrypt_session_secrets(&mk, "u1", &wrapped, "").unwrap();
        let file = crate::session::SessionFile {
            uid: "u1".into(),
            encrypted_secrets: Some(enc),
            ..Default::default()
        };
        let (bundle, is_legacy) = unseal_session_file(&mk, &file).unwrap();
        assert!(!is_legacy);
        assert_eq!(bundle.secret_key, "sk-legacy");
        assert_eq!(bundle.refresh_token, None);
        assert_eq!(bundle.session_end_ts, None);
        assert_eq!(bundle.last_renew_at, None);
    }

    #[test]
    fn renew_outcome_266_clears_refresh_token_and_keeps_live_session() {
        let dir = temp_dir("266");
        let ctx = Arc::new(EngineContext::new_headless(dir.clone()).unwrap());
        let mk = [0x66u8; 32];
        let sess = LoggedSession {
            uid: "500001".into(),
            secret_key: "sk-live".into(),
            imei: "imei-live".into(),
            service_map: json!({"aext": ["https://aext.chat.zalo.me"]}),
            zpw_ws: vec!["wss://chat.zalo.me".into()],
            raw_login_info: json!({}),
            refresh_token: Some("kt-secret-1".into()),
            session_end_ts: Some(1_850_000_000),
        };
        activate_qr_session_with_key(&ctx, &sess, "zpw_sek=sek-1; foo=1", &json!({}), 0, &mk)
            .unwrap();
        let guard = ctx.session_guard();
        let sess_path = ctx.session_path();

        // First test Renewed rotation.
        apply_renew_outcome_with_key(
            &ctx,
            &guard,
            RenewOutcome::Renewed {
                zpw_sek: "sek-2".into(),
                refresh_token: Some("kt-secret-2".into()),
                session_end_ts: Some(1_860_000_000),
            },
            &mk,
            &sess_path,
            1_800_000_000,
        )
        .unwrap();

        assert_eq!(ctx.cookies.lock().unwrap().as_str(), "zpw_sek=sek-2; foo=1");
        let rs = ctx.renewal_state.lock().unwrap().clone();
        assert_eq!(rs.refresh_token.as_deref(), Some("kt-secret-2"));
        assert_eq!(rs.session_end_ts, Some(1_860_000_000));
        assert_eq!(rs.last_renew_at, Some(1_800_000_000));

        // Now simulate 266 rejection -> clears refresh_token and re-seals while preserving live session.
        apply_renew_outcome_with_key(
            &ctx,
            &guard,
            RenewOutcome::Rejected {
                code: 266,
                message: "invalid token".into(),
            },
            &mk,
            &sess_path,
            1_800_001_000,
        )
        .unwrap();

        assert_eq!(ctx.current_uid().as_deref(), Some("500001"));
        assert_eq!(ctx.cookies.lock().unwrap().as_str(), "zpw_sek=sek-2; foo=1");
        assert!(ctx.renewal_state.lock().unwrap().refresh_token.is_none());
        let saved = read_session_at(&sess_path).unwrap();
        let (unsealed, _) = unseal_session_file(&mk, &saved).unwrap();
        assert_eq!(unsealed.refresh_token, None);
        assert_eq!(unsealed.cookies, "zpw_sek=sek-2; foo=1");
        assert_eq!(
            ctx.db.setting(SESSION_EPOCH_KEY).as_deref(),
            Some(unsealed.session_epoch.as_str())
        );

        let _ = seal_session_bundle(&mk, "500001", &SealedSessionBundle::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
