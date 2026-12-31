//! Multi-account profile orchestration, tray account sync, hidden-in-tray RAM compaction,
//! OCR model unload scheduling, and session reset helpers for [`AppRegistry`].

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model::auth::{AccountProfileSummary, MAX_MULTI_ACCOUNTS, TrayAccountEntry};
use zalo_domain::ports::platform::{
    MemoryTrimPort as _, NotificationPort as _, PlatformShell, SoundPort,
};

use crate::AppRegistry;
use crate::actions;
use crate::media_cache::MediaCache;
use crate::runtime;
use crate::stores::types::{ActiveCallSnapshot, AppEvent};

/// Callback invoked when switching focus/launching a specific account UID (`--account <uid>`).
pub type SwitchAccountCallback = Arc<dyn Fn(&str) + Send + Sync>;
/// Callback invoked when launching the staging window to add a new account (`--add-account`).
pub type AddAccountCallback = Arc<dyn Fn() + Send + Sync>;

/// Registered host-process callbacks for spawning/focusing multi-account GPUI windows.
#[derive(Clone, Default)]
pub(crate) struct AccountSwitchHooks {
    pub(crate) switch_account: Option<SwitchAccountCallback>,
    pub(crate) add_account: Option<AddAccountCallback>,
}

impl std::fmt::Debug for AccountSwitchHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountSwitchHooks")
            .field("has_switch", &self.switch_account.is_some())
            .field("has_add", &self.add_account.is_some())
            .finish()
    }
}

/// Build [`TrayAccountEntry`] rows from persisted [`AccountProfileSummary`] records.
pub(crate) fn build_tray_account_entries(
    accounts: &[AccountProfileSummary],
    current_uid: Option<&str>,
    is_running_uid: impl Fn(&str) -> bool,
) -> Vec<TrayAccountEntry> {
    let cur = current_uid.map(str::trim).filter(|s| !s.is_empty());
    accounts
        .iter()
        .take(MAX_MULTI_ACCOUNTS)
        .map(|a| {
            let is_current = cur == Some(a.uid.as_str());
            let label = if !a.display_name.trim().is_empty() {
                a.display_name.trim().to_string()
            } else {
                a.uid.clone()
            };
            TrayAccountEntry {
                uid: a.uid.clone(),
                label,
                is_current,
                is_running: is_current || is_running_uid(&a.uid),
            }
        })
        .collect()
}

impl AppRegistry {
    /// Register host-process launcher callbacks (`apps/zaly-desktop`) for multi-account window
    /// switching and staging `--add-account` launches.
    pub fn register_account_launcher(
        &self,
        switch_account: SwitchAccountCallback,
        add_account: AddAccountCallback,
    ) {
        if let Ok(mut guard) = self.account_hooks.lock() {
            guard.switch_account = Some(switch_account);
            guard.add_account = Some(add_account);
        }
    }

    /// Update the in-memory cached account profiles on both [`AppRegistry`] and [`SessionStore`].
    pub fn set_cached_accounts(&self, accounts: Vec<AccountProfileSummary>, cx: &mut App) {
        if let Ok(mut guard) = self.cached_accounts.lock() {
            *guard = accounts.clone();
        }
        self.session.update(cx, |s, cx| {
            if s.registered_accounts != accounts {
                s.set_registered_accounts(accounts);
                cx.notify();
            }
        });
    }

    /// Return the cached registered account profiles without hitting disk or `flock()`.
    pub fn cached_registered_accounts(&self, cx: &App) -> Vec<AccountProfileSummary> {
        self.session.read(cx).registered_accounts.clone()
    }

    /// Return whether another account may be added from the cached in-memory account list.
    pub fn cached_can_add_account(&self, cx: &App) -> bool {
        self.session.read(cx).can_add_account
    }

    /// List cached account profiles (max `MAX_MULTI_ACCOUNTS = 3`) without blocking the UI thread.
    pub fn registered_accounts(&self) -> Vec<AccountProfileSummary> {
        self.cached_accounts
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Return `true` when another account may be added (`registered_accounts().len() < 3`).
    pub fn can_add_account(&self) -> bool {
        self.cached_accounts
            .lock()
            .map(|g| g.len() < MAX_MULTI_ACCOUNTS)
            .unwrap_or(true)
    }

    /// Switch to or launch the separate window for `uid` (focuses current window if `uid` matches).
    pub fn switch_to_account(&self, uid: &str, cx: &mut App) {
        let clean = uid.trim();
        if clean.is_empty() {
            return;
        }
        let my_uid = self.session.read(cx).effective_uid().trim().to_string();
        if !my_uid.is_empty() && my_uid == clean {
            self.overlay.update(cx, |_, cx| {
                cx.emit(AppEvent::FocusMainWindow);
            });
            return;
        }
        let cb = self
            .account_hooks
            .lock()
            .ok()
            .and_then(|g| g.switch_account.clone());
        if let Some(switch_cb) = cb {
            let clean_owned = clean.to_string();
            runtime::spawn_bg(async move {
                let _ = tokio::task::spawn_blocking(move || switch_cb(&clean_owned)).await;
            });
        } else {
            tracing::warn!("[accounts] switch_to_account called without registered launcher hook");
        }
    }

    /// Launch the staging `--add-account` QR login window if under the `MAX_MULTI_ACCOUNTS` cap.
    pub fn add_account(&self, cx: &mut App) {
        if !self.can_add_account() {
            let lang = self.lang(cx);
            self.show_toast(
                t(
                    lang,
                    "Chỉ hỗ trợ tối đa 3 tài khoản cùng lúc",
                    "Maximum of 3 parallel accounts reached",
                ),
                true,
                cx,
            );
            return;
        }
        let cb = self
            .account_hooks
            .lock()
            .ok()
            .and_then(|g| g.add_account.clone());
        if let Some(add_cb) = cb {
            runtime::spawn_bg(async move {
                let _ = tokio::task::spawn_blocking(move || add_cb()).await;
            });
        } else {
            tracing::warn!("[accounts] add_account called without registered launcher hook");
        }
    }

    /// Sign out of the currently active account profile (`--account` / current process).
    pub fn sign_out_current_account(&self, cx: &mut App) {
        actions::auth::logout_now(cx);
    }

    /// Synchronize the OS system tray / Dock account list and cached account snapshot off the UI thread.
    pub fn sync_tray_accounts(&self, cx: &mut App) {
        let cur_uid = {
            let s = self.session.read(cx);
            let u = s.effective_uid().trim().to_string();
            if s.logged_in && !u.is_empty() {
                Some(u)
            } else {
                None
            }
        };
        let reg = self.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let engine = Arc::clone(&reg.engine);
            let platform = Arc::clone(&reg.platform);
            let data_dir = platform.data_dir().to_path_buf();
            let accounts = runtime::spawn_bg(async move {
                tokio::task::spawn_blocking(move || {
                    let accounts = engine.registered_accounts();
                    let entries =
                        build_tray_account_entries(&accounts, cur_uid.as_deref(), |uid| {
                            zaly_platform::single_instance::is_profile_instance_running(
                                &data_dir, uid,
                            )
                        });
                    platform.set_tray_accounts(&entries);
                    accounts
                })
                .await
                .unwrap_or_default()
            })
            .await
            .unwrap_or_default();
            cx.update(|cx| {
                reg.set_cached_accounts(accounts, cx);
            });
        })
        .detach();
    }

    /// Flush any deferred `zalo.me/g/...` invite link once authenticated and unlocked.
    pub fn flush_pending_invite_link(&self, cx: &mut App) {
        let unlocked_and_logged_in = {
            let s = self.session.read(cx);
            s.logged_in && !s.app_locked
        };
        if !unlocked_and_logged_in {
            return;
        }
        let pending = self.overlay.update(cx, |o, _| o.pending_invite_link.take());
        if let Some(url) = pending {
            actions::group::open_group_invite_link(url, cx);
        }
    }

    /// Record whether the main window is currently hidden in the system tray.
    ///
    /// When transitioning from hidden (`true`) back to visible (`false`), flushes any queued
    /// dropped GPU images and triggers one immediate catch-up thread refresh if logged in.
    pub fn set_hidden_in_tray(&self, hidden: bool, cx: &mut App) {
        let prev = self.hidden_in_tray.swap(hidden, Ordering::SeqCst);
        if prev && !hidden {
            if cx.try_global::<MediaCache>().is_some() {
                MediaCache::flush_dropped_images(cx);
            }
            if self.logged_in(cx) {
                let guard = self.session_guard(cx);
                let reg_bg = self.clone();
                cx.spawn(async move |cx: &mut AsyncApp| {
                    actions::chat::refresh_threads_async(&reg_bg, &guard, cx).await;
                })
                .detach();
            }
        }
    }

    /// Return `true` when the main window is currently hidden in the system tray.
    pub fn is_hidden_in_tray(&self) -> bool {
        self.hidden_in_tray.load(Ordering::SeqCst)
    }

    /// Cancel any pending debounced OCR model unload timer.
    pub fn cancel_scheduled_ocr_unload(&self) {
        self.ocr_unload_gen.fetch_add(1, Ordering::SeqCst);
    }

    /// Unload the cached local PP-OCRv5 model immediately off the UI thread and purge allocator
    /// pages if a model was released.
    pub fn unload_ocr_model_now(&self) {
        self.cancel_scheduled_ocr_unload();
        let engine = Arc::clone(&self.engine);
        let platform = Arc::clone(&self.platform);
        runtime::spawn_bg(async move {
            let unloaded = tokio::task::spawn_blocking(move || engine.unload_ocr_model())
                .await
                .unwrap_or(false);
            if unloaded {
                platform.purge_allocator_memory();
            }
        });
    }

    /// Schedule an OCR model unload 30 seconds after closing a media viewer/lightbox.
    /// Re-opening a viewer or running OCR within 30s cancels the pending unload via `ocr_unload_gen`.
    pub fn schedule_ocr_unload_after_viewer_close(&self, cx: &mut App) {
        let token = self.ocr_unload_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let reg = self.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_secs(30))
                .await;
            if reg.ocr_unload_gen.load(Ordering::SeqCst) != token {
                return;
            }
            let engine = Arc::clone(&reg.engine);
            let platform = Arc::clone(&reg.platform);
            let _ = runtime::spawn_bg(async move {
                let unloaded = tokio::task::spawn_blocking(move || engine.unload_ocr_model())
                    .await
                    .unwrap_or(false);
                if unloaded {
                    platform.purge_allocator_memory();
                }
            })
            .await;
        })
        .detach();
    }

    /// Release HD lightbox buffers, flush dropped GPU images, shrink SQLite memory, purge
    /// allocator pages, and arm the 30s OCR model unload debounce after closing a media viewer.
    pub fn trim_after_media_viewer_close(&self, cx: &mut App) {
        if cx.try_global::<MediaCache>().is_some() {
            MediaCache::clear_lightbox_hd_on_app(cx);
            MediaCache::flush_dropped_images(cx);
        }
        let engine = Arc::clone(&self.engine);
        let platform = Arc::clone(&self.platform);
        runtime::spawn_bg(async move {
            let _ = tokio::task::spawn_blocking(move || {
                engine.shrink_db_memory();
                platform.purge_allocator_memory();
            })
            .await;
        });
        self.schedule_ocr_unload_after_viewer_close(cx);
    }

    /// Aggressively compact media caches, unload any cached OCR model, shrink SQLite memory,
    /// and return freed allocator pages to the OS when hiding the main window to tray.
    pub fn trim_for_tray_hide(&self, cx: &mut App) {
        self.set_hidden_in_tray(true, cx);
        self.cancel_scheduled_ocr_unload();
        if cx.try_global::<MediaCache>().is_some() {
            MediaCache::trim_for_tray_on_app(cx);
            MediaCache::flush_dropped_images(cx);
        }
        let engine = Arc::clone(&self.engine);
        let platform = Arc::clone(&self.platform);
        runtime::spawn_bg(async move {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = engine.unload_ocr_model();
                engine.shrink_db_memory();
                platform.purge_allocator_memory();
            })
            .await;
        });
    }

    pub fn mark_all_notifs_read(&self, cx: &mut App) {
        let sess_gen = self.session_gen(cx);
        let (seen_ts, read_ids) = self.social.update(cx, |s, cx| {
            let res = s.mark_all_notifs_read();
            cx.notify();
            res
        });
        let unread_tids = self.conversation.update(cx, |c, cx| {
            let cleared = c.clear_all_visible_unread();
            if !cleared.is_empty() {
                cx.notify();
            }
            cleared
        });
        self.sync_unread_badge(cx);
        if !unread_tids.is_empty() {
            self.platform.dismiss_read_threads(&unread_tids);
        }

        let settings = self.settings.read(cx).shell_settings.clone();
        let hide_delivered = settings.hide_delivered;
        let hide_seen = settings.hide_seen;
        let engine = Arc::clone(&self.engine);
        runtime::spawn_bg(async move {
            let eng_blk = Arc::clone(&engine);
            let _ = tokio::task::spawn_blocking(move || {
                if eng_blk.current_session_gen() == sess_gen {
                    eng_blk.social().save_notif_read_state(seen_ts, &read_ids);
                }
            })
            .await;
            if !unread_tids.is_empty() && engine.current_session_gen() == sess_gen {
                let _ = engine
                    .messaging()
                    .mark_all_threads_read(&unread_tids, hide_delivered, hide_seen)
                    .await;
            }
        });
    }

    pub fn mark_notif_read(&self, notif_id: &str, thread_id: &str, cx: &mut App) {
        let sess_gen = self.session_gen(cx);
        let to_save = self.social.update(cx, |s, cx| {
            let mut snapshot = s.mark_notif_read(notif_id);
            if !thread_id.is_empty()
                && let Some(snap2) = s.mark_thread_notifs_read(thread_id)
            {
                snapshot = Some(snap2);
            }
            cx.notify();
            snapshot
        });
        if let Some((seen_ts, read_ids)) = to_save {
            let engine = Arc::clone(&self.engine);
            runtime::spawn_bg(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    if engine.current_session_gen() == sess_gen {
                        engine.social().save_notif_read_state(seen_ts, &read_ids);
                    }
                })
                .await;
            });
        }
    }

    /// Reset all scoped stores and GPU caches when logging out or switching accounts.
    pub fn reset_session_stores(&self, cx: &mut App) {
        actions::call_devices::stop_all_device_tests(cx);
        self.clipboard.clear();
        self.platform.sound_service().stop_ringtone_loop();
        self.platform.sound_service().stop_preview();
        self.platform.close_incoming_call_notification();
        let stale_voice_tmp = self.chat.update(cx, |c, _| c.voice_temp_path.take());
        let stale_paste_temps = self.composer.update(cx, |c, cx| {
            let temps = c.drain_tracked_paste_temps();
            c.reset();
            cx.notify();
            temps
        });
        let engine_bg = Arc::clone(&self.engine);
        runtime::spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                if let Some(p) = stale_voice_tmp {
                    engine_bg.media().cleanup_voice_temp(&p);
                }
                engine_bg.media().cleanup_stale_voice_temps();
                for p in stale_paste_temps {
                    if runtime::is_managed_paste_temp_file(&p) {
                        let _ = std::fs::remove_file(p);
                    }
                }
            })
            .await
            .ok();
        });

        let next_gen = self.engine.current_session_gen();
        self.session.update(cx, |s, cx| {
            s.reset(next_gen);
            cx.emit(AppEvent::LoggedInChanged(false));
            cx.notify();
        });
        self.switch_account_shell_settings_async(None, cx);
        self.conversation.update(cx, |c, cx| {
            c.reset();
            cx.notify();
        });
        self.chat.update(cx, |c, cx| {
            c.reset();
            cx.notify();
        });
        self.info.update(cx, |i, cx| {
            i.reset();
            cx.notify();
        });
        self.social.update(cx, |s, cx| {
            s.reset();
            cx.notify();
        });
        self.picker.update(cx, |p, cx| {
            p.reset();
            cx.notify();
        });
        self.call.update(cx, |c, cx| {
            c.reset();
            cx.emit(AppEvent::SyncIncomingCallWindow(None));
            cx.emit(AppEvent::SyncActiveCallWindow(ActiveCallSnapshot::None));
            cx.notify();
        });
        let doc_drops = self.overlay.update(cx, |o, cx| {
            let drops = o.reset();
            cx.emit(AppEvent::StateChanged);
            cx.notify();
            drops
        });

        if let Ok(mut reg) = self.call_windows.lock() {
            reg.latest_incoming = None;
            reg.latest_active = ActiveCallSnapshot::None;
        }

        if cx.try_global::<MediaCache>().is_some() {
            MediaCache::enqueue_external_drops_on_app(cx, doc_drops);
            MediaCache::clear_on_app(cx);
            MediaCache::flush_dropped_images(cx);
        }
        self.platform.set_unread_badge(0);
        self.sync_tray_accounts(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_tray_account_entries_caps_at_three_and_marks_current_and_running() {
        let accounts = vec![
            AccountProfileSummary {
                uid: "111".into(),
                display_name: "Alice".into(),
                ..Default::default()
            },
            AccountProfileSummary {
                uid: "222".into(),
                display_name: String::new(),
                ..Default::default()
            },
            AccountProfileSummary {
                uid: "333".into(),
                display_name: "Charlie".into(),
                ..Default::default()
            },
            AccountProfileSummary {
                uid: "444".into(),
                display_name: "Ignored".into(),
                ..Default::default()
            },
        ];
        let entries = build_tray_account_entries(&accounts, Some("111"), |uid| uid == "222");
        assert_eq!(entries.len(), MAX_MULTI_ACCOUNTS);
        assert_eq!(entries[0].label, "Alice");
        assert!(entries[0].is_current);
        assert!(entries[0].is_running);
        assert_eq!(entries[1].label, "222");
        assert!(!entries[1].is_current);
        assert!(entries[1].is_running);
        assert_eq!(entries[2].label, "Charlie");
        assert!(!entries[2].is_current);
        assert!(!entries[2].is_running);
    }
}
