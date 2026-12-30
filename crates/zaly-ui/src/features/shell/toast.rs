//! Floating bottom-center Apple capsule HUD toast wrapper bound to `OverlayStore.toast`.

use gpui::{AnyElement, App};
use zaly_state::AppRegistry;

use crate::design::primitives::modal_frame::toast_banner_with_dismiss;
use crate::design::theme::palette_from_app;

/// Render the active toast banner from `OverlayStore.toast` if non-empty and app is unlocked.
pub fn render_toast(cx: &App) -> Option<AnyElement> {
    let reg = AppRegistry::try_get(cx)?;
    if reg.session.read(cx).app_locked {
        return None;
    }
    let (message, error, pal) = {
        let ov = reg.overlay.read(cx);
        if ov.toast.message.trim().is_empty() {
            return None;
        }
        (
            ov.toast.message.clone(),
            ov.toast.error,
            palette_from_app(cx),
        )
    };
    let on_dismiss = if error {
        Some(Box::new(|_: &mut gpui::Window, cx: &mut App| {
            if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                reg.overlay.update(cx, |o, cx| {
                    o.toast.message.clear();
                    o.toast.error = false;
                    o.toast.seq = o.toast.seq.wrapping_add(1);
                    cx.notify();
                });
            }
        })
            as Box<dyn Fn(&mut gpui::Window, &mut App) + 'static>)
    } else {
        None
    };
    Some(toast_banner_with_dismiss(&message, error, pal, on_dismiss))
}
