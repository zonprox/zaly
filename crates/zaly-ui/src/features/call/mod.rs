//! In-window call banner/pill, group call modals, standalone incoming call popup,
//! and standalone active call window.

use gpui::{App, Global};

pub mod active_window;
pub mod group_modals;
pub mod in_window_bar;
pub mod incoming_sync;
pub mod incoming_window;

pub use active_window::{
    ActiveCallWindowView, focus_window as focus_active_call_window,
    is_open as active_call_window_is_open, sync_active_call_window,
};
pub use group_modals::{GroupCallInviteModalView, GroupCallPickModalView};
pub use in_window_bar::{CallPillView, render_call_bar};
pub use incoming_sync::{IncomingWindowManager, sync_incoming_window};
pub use incoming_window::{IncomingCallWindowView, is_open as incoming_window_is_open};

/// Scoped GPUI [`Global`] tracking async `open_window` monotonic generations and in-flight guards.
#[derive(Default)]
pub(super) struct CallWindowOpeningState {
    pub incoming_gen: u64,
    pub incoming_inflight_gen: Option<u64>,
    pub active_gen: u64,
    pub active_inflight_gen: Option<u64>,
}

impl Global for CallWindowOpeningState {}

impl CallWindowOpeningState {
    pub fn ensure_mut(cx: &mut App) -> &mut Self {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
    }
}

/// Reset call-window opening flags on session reset/logout.
pub fn reset_call_window_globals(cx: &mut App) {
    if cx.try_global::<CallWindowOpeningState>().is_some() {
        *cx.global_mut::<CallWindowOpeningState>() = CallWindowOpeningState::default();
    }
}
