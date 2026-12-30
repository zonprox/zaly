//! Contacts workspace, canonical sidebar navigation, tabs, group modals, and contact manager.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, MouseButton, Window, div, px};
use gpui_component::tooltip::Tooltip;
use zaly_state::AppRegistry;

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

pub mod friends_tab;
pub mod group_modals;
pub mod groups_tab;
mod manager_controls;
pub mod manager_modal;
mod manager_queue;
pub mod phone_tab;
pub mod requests_tab;
pub mod sidebar;
pub mod workspace;

pub use group_modals::{CreateGroupModalView, InviteMembersModalView};
pub use manager_modal::{ContactManagerModalView, render_contact_manager_modal};
pub use sidebar::render_contacts_sidebar;
pub use workspace::ContactsPaneView;

pub(super) fn locked_hidden_thread_ids(cx: &App) -> HashSet<String> {
    let conv = AppRegistry::get(cx).conversation.read(cx);
    conv.threads
        .iter()
        .filter(|th| th.hidden && !conv.unlocked_hidden.contains(&th.id))
        .map(|th| th.id.clone())
        .collect()
}

pub(super) fn is_locked_hidden_thread(tid: &str, cx: &App) -> bool {
    let conv = AppRegistry::get(cx).conversation.read(cx);
    conv.threads
        .iter()
        .any(|th| th.id == tid && th.hidden && !conv.unlocked_hidden.contains(&th.id))
}

pub(super) fn hash_strings_sig<'a>(items: impl Iterator<Item = &'a str>) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut sorted: Vec<&str> = items.collect();
    sorted.sort_unstable();
    sorted.len().hash(&mut h);
    for s in sorted {
        s.hash(&mut h);
    }
    h.finish()
}

pub(super) fn empty_notice(text: &'static str, pal: Palette) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .p(px(32.0))
        .child(
            div()
                .text_size(pal.fs(13.0))
                .text_color(pal.muted)
                .child(text),
        )
        .into_any_element()
}

pub(super) fn checkbox_circle(checked: bool, pal: Palette) -> AnyElement {
    div()
        .size(px(20.0))
        .rounded_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(if checked {
            pal.accent
        } else {
            gpui::transparent_black()
        })
        .border_1()
        .border_color(if checked {
            pal.accent
        } else {
            pal.border_strong
        })
        .when(checked, |el| {
            el.child(icon(IconKind::Check, 12.0, pal.accent_ink))
        })
        .into_any_element()
}

pub(super) fn contact_tip_icon_btn(
    id: impl Into<ElementId>,
    kind: IconKind,
    size: f32,
    tooltip: &'static str,
    primary: bool,
    pal: Palette,
    on_click: impl Fn(&gpui::MouseDownEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, hover_bg, fg) = if primary {
        (pal.accent, pal.accent2, pal.accent_ink)
    } else {
        (gpui::transparent_black(), pal.surface3, pal.muted)
    };
    div()
        .id(id)
        .size(px(32.0))
        .rounded(px(Radius::SM))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            cx.stop_propagation();
            on_click(ev, window, cx);
        })
        .child(icon(kind, size, fg))
        .into_any_element()
}
