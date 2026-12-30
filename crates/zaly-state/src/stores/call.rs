//! Scoped GPUI entity store for active 1-on-1 & group calls and live mic-level metering.

use gpui::EventEmitter;
use zalo_domain::model as domain;
use zalo_domain::model::call::LiveFrame;
use zalo_domain::model::settings::ShellSettings;

use super::types::{ActiveCallSnapshot, AppEvent, CallUi, GroupUi, IncomingPopupState};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallDevicesSnapshot {
    pub loaded: bool,
    pub loading: bool,
    pub inputs: Vec<(String, String)>,
    pub outputs: Vec<(String, String)>,
    pub videos: Vec<(String, String, bool)>,
    pub selected_input: String,
    pub selected_output: String,
    pub selected_video: String,
}

#[derive(Debug, Default)]
pub struct CallStore {
    pub call_state: Option<CallUi>,
    pub group_call: Option<GroupUi>,
    pub local_mic_level: f32,
    pub local_speaking_until_ms: u64,
    pub devices: CallDevicesSnapshot,
    pub devices_req_seq: u64,
    pub roster_group_id: String,
    pub roster_group_members: Vec<domain::GroupMember>,
    pub roster_loading: bool,
    pub roster_req_seq: u64,
}

impl EventEmitter<AppEvent> for CallStore {}

impl CallStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_mic_level(&mut self, level: f32, now_ms: i64) {
        let clamped = level.clamp(0.0, 1.0);
        self.local_mic_level = clamped;
        if clamped > 0.045 {
            self.local_speaking_until_ms = (now_ms.max(0) as u64).saturating_add(450);
        }
    }

    pub fn is_local_speaking_now(&self, now_ms: i64) -> bool {
        if self.local_mic_level > 0.045 {
            return true;
        }
        (now_ms.max(0) as u64) < self.local_speaking_until_ms
    }

    pub fn incoming_popup_state(
        &self,
        shell_settings: &ShellSettings,
    ) -> Option<IncomingPopupState> {
        let quick_replies = if shell_settings.quick_reply_enabled {
            shell_settings.quick_replies.clone()
        } else {
            Vec::new()
        };
        if let Some(c) = self.call_state.as_ref().filter(|c| c.state == "incoming") {
            Some(IncomingPopupState {
                call_id: c.call_id.to_string(),
                peer_uid: c.peer_uid.clone(),
                name: c.name.clone(),
                avatar: c.avatar.clone(),
                video: c.video,
                is_group: false,
                quick_replies,
            })
        } else {
            self.group_call
                .as_ref()
                .filter(|g| g.incoming())
                .map(|g| IncomingPopupState {
                    call_id: g.call_id.clone(),
                    peer_uid: g.conv_id.clone(),
                    name: g.name.clone(),
                    avatar: g.avatar.clone(),
                    video: g.video,
                    is_group: true,
                    quick_replies,
                })
        }
    }

    pub fn active_call_snapshot(&self) -> ActiveCallSnapshot {
        if let Some(c) = self
            .call_state
            .as_ref()
            .filter(|c| c.state != "incoming" && c.state != "incoming-ended")
        {
            ActiveCallSnapshot::OneToOne(c.clone())
        } else if let Some(g) = self
            .group_call
            .as_ref()
            .filter(|g| !g.incoming() && g.state != "incoming-ended")
        {
            ActiveCallSnapshot::Group(g.clone())
        } else {
            ActiveCallSnapshot::None
        }
    }

    /// Read the latest decoded video frame for `slot` from an injected [`zalo_rtc::FrameHub`].
    pub fn live_frame(frames: &zalo_rtc::FrameHub, slot: &str) -> Option<LiveFrame> {
        frames.get(slot)
    }

    pub fn reset(&mut self) {
        self.call_state = None;
        self.group_call = None;
        self.local_mic_level = 0.0;
        self.local_speaking_until_ms = 0;
        self.devices = CallDevicesSnapshot::default();
        self.devices_req_seq = self.devices_req_seq.wrapping_add(1);
        self.roster_group_id.clear();
        self.roster_group_members.clear();
        self.roster_loading = false;
        self.roster_req_seq = self.roster_req_seq.wrapping_add(1);
    }
}
