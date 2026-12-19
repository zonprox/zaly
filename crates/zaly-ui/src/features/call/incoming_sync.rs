//! Floating incoming-call window lifecycle manager (`IncomingWindowManager`, `sync_incoming_window`).

use gpui::prelude::*;
use gpui::{
    App, AsyncApp, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowHandle,
    WindowKind, WindowOptions, px, size,
};
use zaly_state::{AppRegistry, IncomingPopupState, actions};

use super::CallWindowOpeningState;
use super::incoming_window::{IncomingCallWindowView, POPUP_W, incoming_window_height, is_open};

/// Lifecycle wrapper delegating to `AppRegistry::call_windows` and [`sync_incoming_window`].
#[derive(Default)]
pub struct IncomingWindowManager;

impl IncomingWindowManager {
    pub fn new() -> Self {
        Self
    }

    pub fn sync(&self, popup: Option<IncomingPopupState>, cx: &mut App) {
        sync_incoming_window(popup, cx);
    }

    pub fn is_open(&self, cx: &App) -> bool {
        is_open(cx)
    }

    pub fn close(&self, cx: &mut App) {
        sync_incoming_window(None, cx);
    }
}

fn close_incoming_handle(wh: WindowHandle<IncomingCallWindowView>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if let Ok(mut g) = reg.call_windows.lock() {
        g.incoming_programmatic_close = true;
    }
    let _ = wh.update(cx, |_, window, _| window.remove_window());
    if let Ok(mut g) = reg.call_windows.lock() {
        g.incoming_programmatic_close = false;
    }
}

/// Sync the GPUI incoming-call floating window with `AppRegistry::call_windows`.
pub fn sync_incoming_window(popup: Option<IncomingPopupState>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let suppressed = {
        let s = reg.session.read(cx);
        !s.logged_in || s.app_locked
    };
    let existing = reg.call_windows.lock().ok().and_then(|g| {
        g.incoming_window
            .and_then(|h| h.downcast::<IncomingCallWindowView>())
    });

    let Some(popup_state) = popup.filter(|_| !suppressed) else {
        CallWindowOpeningState::ensure_mut(cx).incoming_gen =
            CallWindowOpeningState::ensure_mut(cx)
                .incoming_gen
                .wrapping_add(1);
        let taken = reg.call_windows.lock().ok().and_then(|mut g| {
            g.latest_incoming = None;
            g.incoming_window
                .take()
                .and_then(|h| h.downcast::<IncomingCallWindowView>())
        });
        if let Some(wh) = taken {
            close_incoming_handle(wh, cx);
        }
        return;
    };

    if let Ok(mut g) = reg.call_windows.lock() {
        g.latest_incoming = Some(popup_state.clone());
    }

    if let Some(wh) = existing {
        let updated = wh.update(cx, |view, window, cx| {
            view.set_popup(popup_state.clone(), window, cx);
        });
        if updated.is_ok() {
            return;
        }
        if let Ok(mut g) = reg.call_windows.lock() {
            g.incoming_window = None;
        }
    }

    let task_gen = {
        let st = CallWindowOpeningState::ensure_mut(cx);
        st.incoming_gen = st.incoming_gen.wrapping_add(1);
        if st.incoming_inflight_gen.is_some() {
            return;
        }
        st.incoming_inflight_gen = Some(st.incoming_gen);
        st.incoming_gen
    };

    let init_h = incoming_window_height(&popup_state, cx);
    let bounds = WindowBounds::centered(None, size(px(POPUP_W), px(init_h)), cx);
    let options = WindowOptions {
        window_bounds: Some(bounds),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some("zaly-incoming-call".to_string()),
        ..Default::default()
    };

    let initial_popup = popup_state;
    let is_group_close = initial_popup.is_group;
    let open_task = cx.open_window(options, move |window, cx| {
        window.on_window_should_close(cx, move |_window, cx| {
            let reg = AppRegistry::cloned(cx);
            let prog = if let Ok(mut g) = reg.call_windows.lock() {
                g.incoming_window = None;
                g.incoming_programmatic_close
            } else {
                false
            };
            if !prog {
                let still_incoming = {
                    let c = reg.call.read(cx);
                    if is_group_close {
                        c.group_call.as_ref().is_some_and(|g| g.incoming())
                    } else {
                        c.call_state
                            .as_ref()
                            .is_some_and(|st| st.state == "incoming")
                    }
                };
                if still_incoming {
                    if is_group_close {
                        actions::call_group::group_decline(cx);
                    } else {
                        actions::call::call_decline(cx);
                    }
                }
            }
            true
        });

        cx.new(|cx| IncomingCallWindowView::new(initial_popup, cx))
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = open_task.await;
        cx.update(|cx| {
            let (cur_gen, was_cleared) = {
                let st = CallWindowOpeningState::ensure_mut(cx);
                if st.incoming_inflight_gen == Some(task_gen) {
                    st.incoming_inflight_gen = None;
                }
                (st.incoming_gen, st.incoming_gen != task_gen)
            };
            let _ = cur_gen;
            let Ok(wh) = res else {
                return;
            };
            let reg = AppRegistry::cloned(cx);
            let suppressed = {
                let s = reg.session.read(cx);
                !s.logged_in || s.app_locked
            };
            let latest = reg
                .call_windows
                .lock()
                .ok()
                .and_then(|g| g.latest_incoming.clone());
            if suppressed || was_cleared || latest.is_none() {
                close_incoming_handle(wh, cx);
                if !suppressed && let Some(next_popup) = latest {
                    sync_incoming_window(Some(next_popup), cx);
                }
                return;
            }
            let Some(latest_popup) = latest else {
                close_incoming_handle(wh, cx);
                return;
            };
            let prev_handle = if let Ok(mut g) = reg.call_windows.lock() {
                let prev = g
                    .incoming_window
                    .take()
                    .and_then(|h| h.downcast::<IncomingCallWindowView>());
                g.incoming_window = Some(wh.into());
                prev
            } else {
                None
            };
            if let Some(old_wh) = prev_handle {
                close_incoming_handle(old_wh, cx);
            }
            let _ = wh.update(cx, |view, window, cx| {
                view.set_popup(latest_popup, window, cx);
            });
        });
    })
    .detach();
}
