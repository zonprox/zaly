//! Typed 1-on-1 & group VoIP call control service backed by `zalo_rtc`.

mod preview;

use std::sync::Arc;

use zalo_domain::model::call::{AudioDeviceLists, IncomingCallInfo, LiveFrame, VideoDeviceInfo};
use zalo_rtc::RtcHost;

pub(crate) use preview::CameraPreviewHandle;

use crate::context::{EngineContext, GuardedRtcHost};
use crate::social::groups::group_info;

/// Parameters for starting an outgoing group call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupCallStartRequest {
    pub conv_id: String,
    pub name: String,
    pub avatar: String,
    pub video: bool,
    pub member_ids: Option<Vec<String>>,
}

fn parse_call_id(raw: &str) -> Result<u64, String> {
    raw.trim()
        .parse::<u64>()
        .map_err(|_| "invalid call_id".to_string())
}

/// Instance-owned 1-on-1 VoIP, group call, device preference, and live video frame service.
#[derive(Clone)]
pub struct CallsService<'a> {
    pub(crate) ctx: &'a EngineContext,
}

impl<'a> CallsService<'a> {
    pub(crate) fn new(ctx: &'a EngineContext) -> Self {
        Self { ctx }
    }

    fn host(&self) -> Arc<dyn RtcHost> {
        Arc::new(GuardedRtcHost {
            ctx: Arc::new(self.ctx.clone()),
            guard: self.ctx.session_guard(),
        })
    }

    pub fn invite(&self, peer_uid: &str, video: bool) -> Result<u64, String> {
        zalo_rtc::one_to_one::invite(&self.host(), &self.ctx.call, peer_uid, video)
    }

    pub fn accept(&self, call_id: &str) -> Result<(), String> {
        zalo_rtc::one_to_one::accept(&self.host(), &self.ctx.call, parse_call_id(call_id)?)
    }

    pub fn accept_with_options(&self, call_id: &str, cam_start_off: bool) -> Result<(), String> {
        zalo_rtc::one_to_one::accept_with_options(
            &self.host(),
            &self.ctx.call,
            parse_call_id(call_id)?,
            cam_start_off,
        )
    }

    pub fn decline(&self, call_id: &str) -> Result<(), String> {
        zalo_rtc::one_to_one::decline(&self.host(), &self.ctx.call, parse_call_id(call_id)?);
        Ok(())
    }

    pub fn hangup(&self, _call_id: &str) -> bool {
        zalo_rtc::one_to_one::hangup(&self.ctx.call)
    }

    pub fn mute(&self, call_id: &str, muted: bool) -> bool {
        zalo_rtc::one_to_one::mute(&self.ctx.call, parse_call_id(call_id).unwrap_or(0), muted)
    }

    pub fn speaker_off(&self, off: bool) -> bool {
        zalo_rtc::one_to_one::set_speaker_off(&self.ctx.call, off)
    }

    pub fn camera(&self, on: bool) -> bool {
        zalo_rtc::one_to_one::set_camera(&self.ctx.call, on)
    }

    /// Set 1-on-1 camera state only when the active call matches `expected_call_id` (if provided).
    pub fn set_camera_for_call(&self, expected_call_id: Option<&str>, on: bool) -> bool {
        if let Some(expected) = expected_call_id {
            let Ok(expected_id) = parse_call_id(expected) else {
                return false;
            };
            if self.ctx.call.call_id() != Some(expected_id) {
                return false;
            }
        }
        zalo_rtc::one_to_one::set_camera(&self.ctx.call, on)
    }

    pub async fn screen_share(&self, on: bool) -> Result<bool, String> {
        zalo_rtc::one_to_one::set_screen_share(&self.ctx.call, on).await
    }

    pub fn set_audio_device(&self, input: Option<String>, output: Option<String>) -> bool {
        zalo_rtc::one_to_one::set_audio_device(self.ctx, &self.ctx.call, input, output)
    }

    pub fn incoming(&self) -> Option<IncomingCallInfo> {
        zalo_rtc::one_to_one::incoming(&self.ctx.call)
    }

    pub fn list_audio_devices(&self) -> AudioDeviceLists {
        zalo_rtc::devices::list_audio_devices()
    }

    pub fn default_audio_devices(&self) -> (String, String) {
        zalo_rtc::devices::preferred_audio_devices(&self.ctx.data_dir)
    }

    pub fn saved_audio_device_prefs(&self) -> (String, String) {
        zalo_rtc::devices::saved_audio_device_prefs(&self.ctx.data_dir)
    }

    pub fn saved_video_device_pref(&self) -> String {
        zalo_rtc::devices::saved_camera_device_pref(&self.ctx.data_dir)
    }

    pub fn list_video_devices(&self) -> Vec<VideoDeviceInfo> {
        zalo_rtc::devices::list_video_devices()
    }

    pub fn default_video_device(&self) -> String {
        zalo_rtc::devices::preferred_camera_device(&self.ctx.data_dir)
    }

    pub fn set_video_device(&self, path: &str) {
        zalo_rtc::devices::save_camera_device_pref(&self.ctx.data_dir, path);
    }

    pub fn frame(&self, slot: &str) -> Option<LiveFrame> {
        self.ctx.frames.get(slot)
    }

    pub fn clear_frame(&self, slot: &str) {
        self.ctx.frames.clear(slot);
    }

    pub fn clear_frames_prefix(&self, prefix: &str) {
        self.ctx.frames.clear_prefix(prefix);
    }

    pub async fn group_start(&self, req: GroupCallStartRequest) -> Result<(), String> {
        let guard = self.ctx.session_guard();
        let info = group_info(self.ctx, &req.conv_id).await;
        if !self.ctx.check_session_guard(&guard) {
            return Err("session changed while preparing group call".into());
        }
        // Group invite endpoints require numeric `userId` (`m.uid`), never 32-char `globalId`.
        let members: Vec<(String, String, String)> = info
            .members
            .iter()
            .filter(|m| !m.uid.trim().is_empty())
            .filter(|m| match &req.member_ids {
                None => true,
                Some(ids) => {
                    ids.is_empty()
                        || ids
                            .iter()
                            .any(|i| i == &m.uid || (!m.global.is_empty() && i == &m.global))
                }
            })
            .map(|m| (m.uid.trim().to_string(), m.name.clone(), m.avatar.clone()))
            .collect();
        zalo_rtc::group::start(
            &self.host(),
            &self.ctx.group,
            &req.conv_id,
            &req.name,
            &req.avatar,
            req.video,
            &members,
        )
        .await
    }

    pub async fn group_accept(&self, call_id: &str) -> Result<(), String> {
        zalo_rtc::group::accept(&self.host(), &self.ctx.group, call_id).await
    }

    pub async fn group_decline(&self, call_id: &str) -> Result<(), String> {
        zalo_rtc::group::decline(&self.host(), &self.ctx.group, call_id).await
    }

    pub async fn group_hangup(&self) -> Result<(), String> {
        zalo_rtc::group::hangup(&self.host(), &self.ctx.group).await
    }

    pub async fn group_mute(&self, muted: bool) -> Result<(), String> {
        zalo_rtc::group::set_muted(&self.host(), &self.ctx.group, muted).await
    }

    pub async fn group_camera(&self, on: bool) -> Result<(), String> {
        zalo_rtc::group::set_camera(&self.host(), &self.ctx.group, on).await
    }

    /// Set group camera state only when the active group call matches `expected_call_id` (if provided).
    pub async fn group_set_camera_for_call(
        &self,
        expected_call_id: Option<&str>,
        on: bool,
    ) -> Result<(), String> {
        if let Some(expected) = expected_call_id {
            let active_cid = self
                .ctx
                .group
                .snapshot()
                .map(|s| s.call_id)
                .unwrap_or_default();
            if active_cid != expected.trim() {
                return Ok(());
            }
        }
        zalo_rtc::group::set_camera(&self.host(), &self.ctx.group, on).await
    }

    pub async fn group_speaker_off(&self, off: bool) -> Result<(), String> {
        zalo_rtc::group::set_speaker_off(&self.host(), &self.ctx.group, off).await
    }

    pub async fn group_set_audio_device(
        &self,
        input: Option<String>,
        output: Option<String>,
    ) -> Result<(), String> {
        zalo_rtc::group::set_audio_device(&self.host(), &self.ctx.group, input, output).await
    }

    pub async fn group_set_video_device(&self, path: &str) -> Result<(), String> {
        zalo_rtc::devices::save_camera_device_pref(&self.ctx.data_dir, path);
        zalo_rtc::group::restart_camera_if_on(&self.host(), &self.ctx.group).await
    }

    pub async fn group_screen_share(&self, on: bool) -> Result<(), String> {
        zalo_rtc::group::set_screen_share(&self.host(), &self.ctx.group, on).await
    }

    pub async fn group_invite(&self, user_ids: &[String]) -> Result<(), String> {
        zalo_rtc::group::invite_members(&self.host(), &self.ctx.group, user_ids).await
    }
}
