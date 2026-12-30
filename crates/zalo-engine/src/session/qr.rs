//! QR login flow (`qr_start`, `qr_cancel`, `qr_status`, and background poll loop).

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use zalo_domain::events::DomainEvent;
use zalo_domain::model::auth::{AccountProfileSummary, AccountProfileTarget, QrPhase, QrState};
use zalo_protocol::auth::qr::{self, HttpClient};
use zalo_protocol::auth::webqr::WebQrCookieJar;
use zalo_protocol::context::{PC_USER_AGENT, create_pc_context};
use zalo_rtc::RtcHost;
use zalo_storage::vault;

use crate::context::EngineContext;
use crate::session::{
    SESSION_EPOCH_KEY, SealedSessionBundle, accounts, clear_legacy_secret, new_session_epoch,
    sanitize_service_map, sanitize_zpw_ws, seal_session_bundle, write_session_at,
};

/// Result returned synchronously by [`qr_start`] once QR image is ready for display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrStartInfo {
    pub qr_image: String,
    pub expires_in: i64,
    pub poll_interval: i64,
}

#[derive(Clone, Debug)]
pub(super) struct QrPollArgs {
    pub(super) client: HttpClient,
    pub(super) jar: WebQrCookieJar,
    pub(super) scan_url: String,
    pub(super) confirm_url: String,
    pub(super) timeout_secs: i64,
    pub(super) interval_secs: i64,
    pub(super) generation: u64,
}

pub(super) const MAX_QR_REFRESHES: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QrRefreshDecision {
    Refresh,
    AbortLimitReached,
}

pub(crate) fn next_qr_refresh_decision(
    refresh_count: &mut u8,
    max_refreshes: u8,
) -> QrRefreshDecision {
    if *refresh_count >= max_refreshes {
        QrRefreshDecision::AbortLimitReached
    } else {
        *refresh_count = refresh_count.saturating_add(1);
        QrRefreshDecision::Refresh
    }
}

fn emit_qr_status(ctx: &EngineContext, state: QrState) {
    ctx.set_last_status(state.clone());
    ctx.emit(DomainEvent::QrStatus(state));
}

fn qr_attempt_aborted(ctx: &EngineContext, generation: u64) -> bool {
    generation != ctx.current_qr_generation() || ctx.cancel_flag()
}

#[cfg(test)]
pub(crate) fn activate_qr_session_with_key(
    ctx: &Arc<EngineContext>,
    sess: &qr::LoggedSession,
    cookies: &str,
    confirm_data: &Value,
    generation: u64,
    master_key: &[u8; 32],
) -> Result<(String, bool, Option<String>, Vec<String>), String> {
    let keyring_entry =
        accounts::resolve_keyring_entry_for_login(&ctx.data_dir, &sess.uid, &ctx.profile_target)?;
    activate_qr_session_with_key_and_entry(
        ctx,
        sess,
        cookies,
        confirm_data,
        generation,
        master_key,
        &keyring_entry,
    )
}

pub(crate) fn activate_qr_session_with_key_and_entry(
    ctx: &Arc<EngineContext>,
    sess: &qr::LoggedSession,
    cookies: &str,
    confirm_data: &Value,
    generation: u64,
    master_key: &[u8; 32],
    keyring_entry: &str,
) -> Result<(String, bool, Option<String>, Vec<String>), String> {
    if qr_attempt_aborted(ctx, generation) {
        return Err("QR login cancelled or superseded".into());
    }
    let clean_ws = sanitize_zpw_ws(&sess.zpw_ws);
    let clean_smap = sanitize_service_map(sess.service_map.clone());
    let epoch = new_session_epoch()?;
    let imei = if sess.imei.is_empty() {
        EngineContext::lock(&ctx.ctx)
            .ok()
            .and_then(|g| g.imei.clone())
            .unwrap_or_default()
    } else {
        sess.imei.clone()
    };
    let refresh_token = sess
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            confirm_data
                .get("zpw_kt")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    let bundle = SealedSessionBundle {
        secret_key: sess.secret_key.clone(),
        cookies: cookies.to_string(),
        service_map: clean_smap.clone(),
        zpw_ws: clean_ws.clone(),
        imei: Some(imei.clone()),
        session_epoch: epoch.clone(),
        refresh_token: refresh_token.clone(),
        session_end_ts: sess.session_end_ts,
        last_renew_at: None,
    };
    let sealed_file = seal_session_bundle(master_key, &sess.uid, &bundle)?;
    let sess_path = accounts::session_path_for_account(&ctx.data_dir, &sess.uid, keyring_entry)?;

    let was_already_registered = accounts::list_accounts(&ctx.data_dir)
        .iter()
        .any(|a| a.uid == sess.uid.trim());
    accounts::register_or_update_account(
        &ctx.data_dir,
        AccountProfileSummary {
            uid: sess.uid.clone(),
            display_name: String::new(),
            avatar: String::new(),
            keyring_entry: keyring_entry.to_string(),
            last_active_ms: 0,
        },
        matches!(ctx.profile_target, AccountProfileTarget::PrimaryOrDefault),
    )?;

    // Tear down any active 1-on-1 call, incoming call, group call, live WS, and sync
    // BEFORE switching DB accounts so nothing crosses the account boundary.
    ctx.sync.request_cancel();
    ctx.stop_live();
    crate::sync::reset_state(ctx);
    let _ = zalo_rtc::one_to_one::hangup(&ctx.call);
    zalo_rtc::group::force_stop(ctx.as_ref(), &ctx.group);
    if let Err(e) = ctx.clear_session_state() {
        if !was_already_registered {
            let _ = accounts::remove_account(&ctx.data_dir, &sess.uid);
        }
        return Err(e);
    }
    if let Some(inc) = ctx.call.incoming() {
        let host: Arc<dyn RtcHost> = Arc::new(ctx.as_ref().clone());
        zalo_rtc::one_to_one::decline(&host, &ctx.call, inc.call_id);
    }

    if qr_attempt_aborted(ctx, generation) {
        if !was_already_registered {
            let _ = accounts::remove_account(&ctx.data_dir, &sess.uid);
        }
        return Err("QR login cancelled or superseded".into());
    }

    if let Err(e) = ctx
        .db
        .switch_account_with_master_key(&ctx.data_dir, &sess.uid, master_key)
    {
        if !was_already_registered {
            let _ = accounts::remove_account(&ctx.data_dir, &sess.uid);
        }
        return Err(e);
    }
    ctx.db.set_setting(SESSION_EPOCH_KEY, &epoch);

    if let Err(e) = write_session_at(&sess_path, &sealed_file) {
        let _ = ctx.db.switch_to_empty();
        let _ = ctx.clear_session_state();
        if !was_already_registered {
            let _ = accounts::remove_account(&ctx.data_dir, &sess.uid);
        }
        return Err(format!("failed to persist sealed session: {e}"));
    }
    ctx.set_active_keyring_entry(Some(keyring_entry.to_string()));
    clear_legacy_secret();

    ctx.webqr_jar.clear_cookies();
    ctx.webqr_jar.seed_cookie_string(cookies);

    // Persist My Documents (`send2me_id`) immediately on QR login so it is searchable
    // and displayed even before initial thread sync finishes.
    if let Some(cloud_id) = sess
        .raw_login_info
        .get("send2me_id")
        .or_else(|| sess.raw_login_info.get("send2meId"))
        .or_else(|| sess.raw_login_info.get("send2me"))
        .or_else(|| sess.raw_login_info.get("cloud_id"))
        .or_else(|| sess.raw_login_info.pointer("/extra_ver/send2me_id"))
        .and_then(|v| {
            v.as_str()
                .map(|s| s.trim().to_string())
                .or_else(|| v.as_i64().map(|n| n.to_string()))
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .filter(|s| !s.is_empty() && s != "0")
    {
        ctx.db.set_setting("send2me_id", &cloud_id);
        ctx.db.remember_conversation(
            &cloud_id,
            zalo_domain::model::DEFAULT_MY_DOCUMENTS_NAME,
            "",
            "cloud",
        );
    }

    if let Ok(mut g) = EngineContext::lock(&ctx.ctx) {
        g.uid = Some(sess.uid.clone());
        g.secret_key = Some(sess.secret_key.clone());
        g.imei = Some(imei);
    }
    if let Ok(mut c) = EngineContext::lock(&ctx.cookies) {
        *c = cookies.to_string();
    }
    if let Ok(mut sm) = EngineContext::lock(&ctx.service_map) {
        *sm = clean_smap;
    }
    if let Ok(mut ws) = EngineContext::lock(&ctx.zpw_ws) {
        *ws = clean_ws.clone();
    }
    if let Ok(mut rs) = ctx.renewal_state.lock() {
        rs.refresh_token = refresh_token;
        rs.session_end_ts = sess.session_end_ts;
        rs.last_renew_at = None;
    }

    let sync_intent = qr::detect_mobile_sync_intent(confirm_data, &sess.raw_login_info);
    let fresh_db = ctx.db.setting("initial_sync_done").is_none() && ctx.db.message_count() == 0;
    let auto_sync = match sync_intent.enabled {
        Some(true) => true,
        Some(false) => {
            ctx.db.set_setting("initial_sync_done", "skipped");
            false
        }
        None => fresh_db,
    };

    tracing::info!(
        "[session] saved sealed session services={} auto_sync={}",
        sess.service_map.as_object().map(|o| o.len()).unwrap_or(0),
        auto_sync
    );

    Ok((sess.uid.clone(), auto_sync, sync_intent.temp_key, clean_ws))
}

pub(crate) async fn qr_start(ctx: &Arc<EngineContext>) -> Result<QrStartInfo, String> {
    tracing::info!("[qr] qr_start (pc flow, isolated cookie jar)");
    ctx.reset_account_caches();
    // Always use a fresh cookie-store-disabled HTTP client and a fresh WebQrCookieJar per QR
    // login attempt so stale cookies from a prior session never trigger `getLoginInfo` error 102.
    let client = qr::qr_http_client().map_err(|e| e.to_string())?;
    let qr_jar = WebQrCookieJar::new();
    let mut work_ctx = create_pc_context(None);
    work_ctx.imei = Some(zalo_protocol::utils::new_imei(PC_USER_AGENT));
    work_ctx.secret_key = None;
    work_ctx.uid = None;

    ctx.set_cancel(false);
    let generation = ctx.next_qr_generation();
    ctx.set_last_status(QrState {
        phase: QrPhase::Waiting,
        ..Default::default()
    });

    let begun = qr::request_qr(&client, &mut work_ctx, &qr_jar)
        .await
        .map_err(|e| {
            tracing::warn!("[qr] reqqr failed: {e}");
            e.to_string()
        })?;
    if qr_attempt_aborted(ctx, generation) {
        return Err("QR login cancelled".into());
    }
    tracing::info!(
        "[qr] pc QR ok img_len={} timeout={}",
        begun.qr_image_b64.len(),
        begun.timeout_secs
    );

    let image = begun.qr_image_b64.clone();
    let expires_in = begun.timeout_secs;
    let poll_interval = begun.retry_secs.max(2);
    let args = QrPollArgs {
        client,
        jar: qr_jar,
        scan_url: begun.scan_url,
        confirm_url: begun.confirm_url,
        timeout_secs: begun.timeout_secs.max(60),
        interval_secs: begun.retry_secs.max(2),
        generation,
    };

    emit_qr_status(
        ctx,
        QrState {
            phase: QrPhase::Waiting,
            qr_image: Some(image.clone()),
            ..Default::default()
        },
    );

    let ctx_bg = Arc::clone(ctx);
    tokio::spawn(async move {
        qr_poll_loop(ctx_bg, args, work_ctx).await;
    });

    Ok(QrStartInfo {
        qr_image: image,
        expires_in,
        poll_interval,
    })
}

async fn perform_qr_refresh(
    ctx: &EngineContext,
    args: &mut QrPollArgs,
    work_ctx: &mut zalo_protocol::context::Context,
    refresh_count: &mut u8,
) -> Result<Instant, ()> {
    if next_qr_refresh_decision(refresh_count, MAX_QR_REFRESHES)
        == QrRefreshDecision::AbortLimitReached
    {
        tracing::warn!("[qr] NeedsRefresh limit ({MAX_QR_REFRESHES}) reached; stopping QR loop");
        emit_qr_status(
            ctx,
            QrState {
                phase: QrPhase::Error,
                message: Some("QR refresh limit reached; please try again".to_string()),
                ..Default::default()
            },
        );
        return Err(());
    }
    let fresh_jar = WebQrCookieJar::new();
    let mut next_ctx = create_pc_context(None);
    next_ctx.imei = Some(zalo_protocol::utils::new_imei(PC_USER_AGENT));
    next_ctx.secret_key = None;
    next_ctx.uid = None;
    match qr::request_qr(&args.client, &mut next_ctx, &fresh_jar).await {
        Ok(begun) => {
            if qr_attempt_aborted(ctx, args.generation) {
                return Err(());
            }
            *work_ctx = next_ctx;
            args.jar = fresh_jar;
            args.scan_url = begun.scan_url;
            args.confirm_url = begun.confirm_url;
            args.timeout_secs = begun.timeout_secs.max(60);
            args.interval_secs = begun.retry_secs.max(2);
            let next_deadline =
                Instant::now() + Duration::from_secs(args.timeout_secs.clamp(60, 150) as u64);
            emit_qr_status(
                ctx,
                QrState {
                    phase: QrPhase::Waiting,
                    qr_image: Some(begun.qr_image_b64),
                    refreshed: true,
                    ..Default::default()
                },
            );
            Ok(next_deadline)
        }
        Err(e) => {
            tracing::warn!("[qr] NeedsRefresh reqqr failed: {e}");
            if !qr_attempt_aborted(ctx, args.generation) {
                emit_qr_status(
                    ctx,
                    QrState {
                        phase: QrPhase::Error,
                        message: Some(e.to_string()),
                        ..Default::default()
                    },
                );
            }
            Err(())
        }
    }
}

pub(super) fn apply_qr_rotation(
    ctx: &EngineContext,
    args: &mut QrPollArgs,
    refresh_count: &mut u8,
    qr_image_b64: String,
    scan_url: String,
    confirm_url: String,
) -> Result<Instant, ()> {
    if qr_attempt_aborted(ctx, args.generation) {
        return Err(());
    }
    if next_qr_refresh_decision(refresh_count, MAX_QR_REFRESHES)
        == QrRefreshDecision::AbortLimitReached
    {
        tracing::warn!("[qr] NewQr rotation limit ({MAX_QR_REFRESHES}) reached; stopping QR loop");
        emit_qr_status(
            ctx,
            QrState {
                phase: QrPhase::Error,
                message: Some("QR refresh limit reached; please try again".to_string()),
                ..Default::default()
            },
        );
        return Err(());
    }
    args.scan_url = scan_url;
    if !confirm_url.is_empty() {
        args.confirm_url = confirm_url;
    }
    let next_deadline =
        Instant::now() + Duration::from_secs(args.timeout_secs.clamp(60, 150) as u64);
    emit_qr_status(
        ctx,
        QrState {
            phase: QrPhase::Waiting,
            qr_image: Some(qr_image_b64),
            refreshed: true,
            ..Default::default()
        },
    );
    Ok(next_deadline)
}

async fn qr_poll_loop(
    ctx: Arc<EngineContext>,
    mut args: QrPollArgs,
    mut work_ctx: zalo_protocol::context::Context,
) {
    let mut deadline =
        Instant::now() + Duration::from_secs(args.timeout_secs.clamp(60, 150) as u64);
    let mut refresh_count: u8 = 0;

    let confirm_data = 'session: loop {
        let mut early_confirm: Option<Value> = None;

        loop {
            if args.generation != ctx.current_qr_generation() {
                return;
            }
            if ctx.cancel_flag() {
                emit_qr_status(
                    &ctx,
                    QrState {
                        phase: QrPhase::Cancelled,
                        ..Default::default()
                    },
                );
                return;
            }
            if Instant::now() > deadline {
                emit_qr_status(
                    &ctx,
                    QrState {
                        phase: QrPhase::Expired,
                        ..Default::default()
                    },
                );
                return;
            }
            match qr::poll_scan(&args.client, &args.scan_url, &args.jar).await {
                Ok(qr::QrStatus::NewQr {
                    qr_image_b64,
                    scan_url: s2,
                    confirm_url: c2,
                }) => {
                    let Ok(next_deadline) = apply_qr_rotation(
                        &ctx,
                        &mut args,
                        &mut refresh_count,
                        qr_image_b64,
                        s2,
                        c2,
                    ) else {
                        return;
                    };
                    deadline = next_deadline;
                }
                Ok(qr::QrStatus::NeedsRefresh) => {
                    let Ok(next_deadline) =
                        perform_qr_refresh(&ctx, &mut args, &mut work_ctx, &mut refresh_count)
                            .await
                    else {
                        return;
                    };
                    deadline = next_deadline;
                }
                Ok(qr::QrStatus::Confirmed(data)) => {
                    early_confirm = Some(data);
                    break;
                }
                Ok(qr::QrStatus::Waiting) => {
                    if qr_attempt_aborted(&ctx, args.generation) {
                        return;
                    }
                    emit_qr_status(
                        &ctx,
                        QrState {
                            phase: QrPhase::Waiting,
                            ..Default::default()
                        },
                    );
                }
                Ok(qr::QrStatus::Scanned { avatar, name }) => {
                    if qr_attempt_aborted(&ctx, args.generation) {
                        return;
                    }
                    emit_qr_status(
                        &ctx,
                        QrState {
                            phase: QrPhase::Scanned,
                            avatar: Some(avatar),
                            name: Some(name),
                            ..Default::default()
                        },
                    );
                    break;
                }
                Ok(qr::QrStatus::Expired) => {
                    emit_qr_status(
                        &ctx,
                        QrState {
                            phase: QrPhase::Expired,
                            ..Default::default()
                        },
                    );
                    return;
                }
                Err(e) => {
                    tracing::warn!("[qr] scan poll: {e}");
                    if qr_attempt_aborted(&ctx, args.generation) {
                        return;
                    }
                    emit_qr_status(
                        &ctx,
                        QrState {
                            phase: QrPhase::Waiting,
                            ..Default::default()
                        },
                    );
                }
            }
            tokio::time::sleep(Duration::from_secs(args.interval_secs.max(2) as u64)).await;
        }

        if let Some(data) = early_confirm {
            break 'session data;
        }

        let confirm_deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if args.generation != ctx.current_qr_generation() {
                return;
            }
            if ctx.cancel_flag() {
                emit_qr_status(
                    &ctx,
                    QrState {
                        phase: QrPhase::Cancelled,
                        ..Default::default()
                    },
                );
                return;
            }
            if Instant::now() > confirm_deadline {
                emit_qr_status(
                    &ctx,
                    QrState {
                        phase: QrPhase::Expired,
                        ..Default::default()
                    },
                );
                return;
            }
            match qr::poll_confirm(&args.client, &args.confirm_url, &args.jar).await {
                Ok(qr::QrStatus::Confirmed(data)) => break 'session data,
                Ok(qr::QrStatus::NeedsRefresh) => {
                    let Ok(next_deadline) =
                        perform_qr_refresh(&ctx, &mut args, &mut work_ctx, &mut refresh_count)
                            .await
                    else {
                        return;
                    };
                    deadline = next_deadline;
                    tokio::time::sleep(Duration::from_secs(args.interval_secs.max(2) as u64)).await;
                    continue 'session;
                }
                Ok(qr::QrStatus::NewQr {
                    qr_image_b64,
                    scan_url: s2,
                    confirm_url: c2,
                }) => {
                    let Ok(next_deadline) = apply_qr_rotation(
                        &ctx,
                        &mut args,
                        &mut refresh_count,
                        qr_image_b64,
                        s2,
                        c2,
                    ) else {
                        return;
                    };
                    deadline = next_deadline;
                    tokio::time::sleep(Duration::from_secs(args.interval_secs.max(2) as u64)).await;
                    continue 'session;
                }
                Ok(qr::QrStatus::Expired) => {
                    emit_qr_status(
                        &ctx,
                        QrState {
                            phase: QrPhase::Expired,
                            ..Default::default()
                        },
                    );
                    return;
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("[qr] confirm poll: {e}"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    };

    if args.generation != ctx.current_qr_generation() {
        return;
    }
    if ctx.cancel_flag() {
        emit_qr_status(
            &ctx,
            QrState {
                phase: QrPhase::Cancelled,
                ..Default::default()
            },
        );
        return;
    }

    emit_qr_status(
        &ctx,
        QrState {
            phase: QrPhase::Confirmed,
            ..Default::default()
        },
    );
    tracing::info!("[qr] confirmed -> complete_login");

    match qr::complete_login(&args.client, &mut work_ctx, &args.jar).await {
        Ok(sess) => {
            if args.generation != ctx.current_qr_generation() {
                return;
            }
            if ctx.cancel_flag() {
                emit_qr_status(
                    &ctx,
                    QrState {
                        phase: QrPhase::Cancelled,
                        ..Default::default()
                    },
                );
                return;
            }
            let cookies = args.jar.cookie_header();
            let keyring_entry = match accounts::resolve_keyring_entry_for_login(
                &ctx.data_dir,
                &sess.uid,
                &ctx.profile_target,
            ) {
                Ok(entry) => entry,
                Err(e) => {
                    tracing::warn!("[session] account registration blocked: {e}");
                    emit_qr_status(
                        &ctx,
                        QrState {
                            phase: QrPhase::Error,
                            message: Some(e),
                            ..Default::default()
                        },
                    );
                    return;
                }
            };
            let entry_bg = keyring_entry.clone();
            let master_key = match tokio::task::spawn_blocking(move || {
                vault::try_load_or_create_master_key_for_entry(&entry_bg)
            })
            .await
            {
                Ok(Ok(mk)) => mk,
                Ok(Err(e)) => {
                    tracing::error!(
                        "[session] keyring unavailable, refusing plaintext session: {e}"
                    );
                    emit_qr_status(
                        &ctx,
                        QrState {
                            phase: QrPhase::Error,
                            message: Some(e),
                            ..Default::default()
                        },
                    );
                    return;
                }
                Err(e) => {
                    emit_qr_status(
                        &ctx,
                        QrState {
                            phase: QrPhase::Error,
                            message: Some(e.to_string()),
                            ..Default::default()
                        },
                    );
                    return;
                }
            };
            match activate_qr_session_with_key_and_entry(
                &ctx,
                &sess,
                &cookies,
                &confirm_data,
                args.generation,
                &master_key,
                &keyring_entry,
            ) {
                Ok((uid, auto_sync, temp_key, ws_urls)) => {
                    ctx.emit(DomainEvent::QrDone {
                        uid: uid.clone(),
                        ws_urls,
                        auto_sync,
                    });
                    crate::realtime::start(Arc::clone(&ctx));
                    crate::session::renew::spawn_renewal_loop(Arc::clone(&ctx));
                    if auto_sync {
                        let sync_type = if temp_key.is_some() { 1 } else { 0 };
                        crate::sync::spawn_initial_sync(Arc::clone(&ctx), uid, sync_type, temp_key);
                    }
                }
                Err(e) => {
                    tracing::warn!("[qr] session activation aborted/failed: {e}");
                    if !qr_attempt_aborted(&ctx, args.generation) {
                        emit_qr_status(
                            &ctx,
                            QrState {
                                phase: QrPhase::Error,
                                message: Some(e),
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        }
        Err(e) => {
            tracing::warn!("[qr] complete_login failed: {e}");
            if !qr_attempt_aborted(&ctx, args.generation) {
                emit_qr_status(
                    &ctx,
                    QrState {
                        phase: QrPhase::Error,
                        message: Some(e.to_string()),
                        ..Default::default()
                    },
                );
            }
        }
    }
}
