//! `RtcHost` adapter implementations (both direct and session-guarded) for `EngineContext`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use zalo_domain::config::ZaloCoreConfig;
use zalo_domain::events::DomainEvent;
use zalo_domain::i18n::Lang;
use zalo_domain::model::call::VideoEffectsConfig;
use zalo_rtc::{CallHistoryMsg, RtcHost, SessionSnapshot};
use zalo_storage::{CacheMessage, ConversationLastUpdate};

use super::{EngineContext, SessionGuard};

impl RtcHost for EngineContext {
    fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn session_snapshot(&self) -> Result<SessionSnapshot, String> {
        let parts = self.session_parts()?;
        let service_map = self.service_map_value();
        let zpw_ws = Self::lock(&self.zpw_ws)?.clone();
        Ok(SessionSnapshot {
            uid: parts.uid,
            secret_key: parts.secret,
            imei: parts.imei,
            cookies: parts.cookies,
            service_map,
            zpw_ws,
        })
    }

    fn get_setting(&self, key: &str) -> Option<String> {
        if self.current_uid().is_none() && self.db.current_owner_uid().is_none() {
            return None;
        }
        self.db.setting(key)
    }

    fn set_setting(&self, key: &str, value: &str) {
        if self.current_uid().is_none() && self.db.current_owner_uid().is_none() {
            return;
        }
        self.db.set_setting(key, value);
    }

    fn emit_event(&self, event: DomainEvent) {
        self.emit(event);
    }

    fn record_group_call_log(&self, msg: &CallHistoryMsg) -> bool {
        if self.current_uid().is_none() && self.db.current_owner_uid().is_none() {
            return false;
        }
        let inserted = self.db.cache_message(&CacheMessage {
            thread_id: &msg.thread_id,
            direction: &msg.direction,
            sender: &msg.sender,
            sender_uid: &msg.sender_uid,
            text: &msg.text,
            ts: msg.ts,
            msg_id: None,
            cli_msg_id: Some(&msg.cli_msg_id),
            msg_type: &msg.msg_type,
            content: &msg.content,
        });
        if inserted {
            self.db.update_conversation_last(ConversationLastUpdate {
                id: &msg.thread_id,
                conv_type: &msg.conv_type,
                text: &msg.text,
                msg_type: &msg.msg_type,
                ts: msg.ts,
                msg_id: "",
                cli_msg_id: &msg.cli_msg_id,
            });
        }
        inserted
    }

    fn is_one_to_one_active(&self) -> bool {
        self.call.call_id().is_some()
    }

    fn is_group_active(&self) -> bool {
        self.group.active()
    }

    fn core_config(&self) -> ZaloCoreConfig {
        self.core_config.clone()
    }

    fn lang(&self) -> Lang {
        self.lang()
    }

    fn noise_suppression_enabled(&self) -> bool {
        self.app_config
            .call_noise_suppression_override
            .unwrap_or_else(|| self.call_noise_suppression.load(Ordering::Relaxed))
    }

    fn video_effects(&self) -> VideoEffectsConfig {
        self.call_video_effects
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn selfie_seg_model_path(&self) -> PathBuf {
        crate::media::vbg_download::selfie_seg_model_path(&self.data_dir)
    }
}

/// Session-generation-bound [`RtcHost`] wrapper ensuring async VoIP callbacks (e.g.,
/// `resolve_own_short_uid` or late call logs) cannot write into a subsequent account's DB.
#[derive(Clone)]
pub(crate) struct GuardedRtcHost {
    pub(crate) ctx: Arc<EngineContext>,
    pub(crate) guard: SessionGuard,
}

impl RtcHost for GuardedRtcHost {
    fn data_dir(&self) -> &Path {
        self.ctx.data_dir()
    }

    fn session_snapshot(&self) -> Result<SessionSnapshot, String> {
        if !self.ctx.check_session_guard(&self.guard) {
            return Err("session changed".into());
        }
        self.ctx.session_snapshot()
    }

    fn get_setting(&self, key: &str) -> Option<String> {
        if !self.ctx.check_session_guard(&self.guard) {
            return None;
        }
        self.ctx.get_setting(key)
    }

    fn set_setting(&self, key: &str, value: &str) {
        if !self.ctx.check_session_guard(&self.guard) {
            return;
        }
        self.ctx.set_setting(key, value);
    }

    fn emit_event(&self, event: DomainEvent) {
        if !self.ctx.check_session_guard(&self.guard) {
            return;
        }
        self.ctx.emit_event(event);
    }

    fn record_group_call_log(&self, msg: &CallHistoryMsg) -> bool {
        if !self.ctx.check_session_guard(&self.guard) {
            return false;
        }
        self.ctx.record_group_call_log(msg)
    }

    fn is_one_to_one_active(&self) -> bool {
        self.ctx.is_one_to_one_active()
    }

    fn is_group_active(&self) -> bool {
        self.ctx.is_group_active()
    }

    fn core_config(&self) -> ZaloCoreConfig {
        self.ctx.core_config()
    }

    fn lang(&self) -> Lang {
        self.ctx.lang()
    }

    fn noise_suppression_enabled(&self) -> bool {
        self.ctx.noise_suppression_enabled()
    }

    fn video_effects(&self) -> VideoEffectsConfig {
        self.ctx.video_effects()
    }

    fn selfie_seg_model_path(&self) -> PathBuf {
        self.ctx.selfie_seg_model_path()
    }
}
