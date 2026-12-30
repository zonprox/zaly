//! 120Hz GPUI anti-peek privacy masking primitives using `.group()` and `.group_hover()`.
//!
//! All overlays avoid `.occlude()` and mouse listeners so clicks pass straight through
//! to underlying rows, media cells, and buttons, with zero per-mousemove `cx.notify()` churn.

use gpui::prelude::*;
use gpui::{AnyElement, App, Hsla, SharedString, div, px};
use zalo_domain::model::settings::ShellSettings;
use zaly_state::AppRegistry;

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::p;

/// Snapshot of the 5 ZaDark-style anti-peek privacy flags from [`ShellSettings`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AntiPeekFlags {
    pub hide_preview: bool,
    pub hide_chat: bool,
    pub hide_avatars: bool,
    pub hide_names: bool,
    pub hide_info: bool,
}

impl AntiPeekFlags {
    /// Derive anti-peek flags from [`ShellSettings`].
    pub fn from_settings(s: &ShellSettings) -> Self {
        Self {
            hide_preview: s.privacy_hide_preview,
            hide_chat: s.privacy_hide_chat_content,
            hide_avatars: s.privacy_hide_avatars,
            hide_names: s.privacy_hide_names,
            hide_info: s.privacy_hide_info_panel,
        }
    }

    /// Read current anti-peek flags from [`AppRegistry`] (defaults to all `false` if uninitialized).
    pub fn from_app(cx: &App) -> Self {
        AppRegistry::try_get(cx)
            .map(|reg| Self::from_settings(&reg.settings.read(cx).shell_settings))
            .unwrap_or_default()
    }
}

/// Mask a shrink-wrapped or column-width text element with `dots_text` (`"••••••"`),
/// revealing on `hover_group` hover.
pub fn mask_text_dots(
    real_el: AnyElement,
    dots_text: &str,
    masked: bool,
    hover_group: &str,
    text_px: f32,
    color: Hsla,
) -> AnyElement {
    if !masked {
        return real_el;
    }
    let grp = SharedString::from(hover_group.to_string());
    let grp2 = grp.clone();
    div()
        .relative()
        .min_w(px(36.0))
        .max_w_full()
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .min_w_0()
                .opacity(0.0)
                .group_hover(grp, |s| s.opacity(1.0))
                .child(real_el),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .opacity(1.0)
                .group_hover(grp2, |s| s.opacity(0.0))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(p(text_px))
                        .text_color(color)
                        .truncate()
                        .child(dots_text.to_string()),
                ),
        )
        .into_any_element()
}

/// Mask a `flex_1().min_w_0()` text element with `dots_text` (`"••••••"`),
/// revealing on `hover_group` hover while preserving flex expansion.
pub fn mask_flex_text_dots(
    real_el: AnyElement,
    dots_text: &str,
    masked: bool,
    hover_group: &str,
    text_px: f32,
    color: Hsla,
) -> AnyElement {
    if !masked {
        return real_el;
    }
    let grp = SharedString::from(hover_group.to_string());
    let grp2 = grp.clone();
    div()
        .relative()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .opacity(0.0)
                .group_hover(grp, |s| s.opacity(1.0))
                .child(real_el),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .opacity(1.0)
                .group_hover(grp2, |s| s.opacity(0.0))
                .child(
                    div()
                        .w_full()
                        .min_w(px(0.0))
                        .text_size(p(text_px))
                        .text_color(color)
                        .truncate()
                        .child(dots_text.to_string()),
                ),
        )
        .into_any_element()
}

/// Mask a shrink-wrapped content block (e.g. a message bubble or thumbnail tile)
/// by dimming `real_el` to `dim_opacity` and optionally overlaying `placeholder`,
/// revealing on `hover_group` hover.
pub fn mask_content_area(
    real_el: AnyElement,
    masked: bool,
    hover_group: &str,
    dim_opacity: f32,
    placeholder: Option<AnyElement>,
) -> AnyElement {
    if !masked {
        return real_el;
    }
    let grp = SharedString::from(hover_group.to_string());
    let grp2 = grp.clone();
    let mut wrap = div().relative().min_w(px(0.0)).max_w_full().child(
        div()
            .min_w(px(0.0))
            .max_w_full()
            .opacity(dim_opacity)
            .group_hover(grp, |s| s.opacity(1.0))
            .child(real_el),
    );
    if let Some(ph) = placeholder {
        wrap = wrap.child(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .opacity(1.0)
                .group_hover(grp2, |s| s.opacity(0.0))
                .child(ph),
        );
    }
    wrap.into_any_element()
}

/// Full-width variant of [`mask_content_area`] for cards, rows, and banners that span `w_full()`.
pub fn mask_content_area_full(
    real_el: AnyElement,
    masked: bool,
    hover_group: &str,
    dim_opacity: f32,
    placeholder: Option<AnyElement>,
) -> AnyElement {
    if !masked {
        return real_el;
    }
    let grp = SharedString::from(hover_group.to_string());
    let grp2 = grp.clone();
    let mut wrap = div().relative().w_full().min_w(px(0.0)).child(
        div()
            .w_full()
            .min_w(px(0.0))
            .opacity(dim_opacity)
            .group_hover(grp, |s| s.opacity(1.0))
            .child(real_el),
    );
    if let Some(ph) = placeholder {
        wrap = wrap.child(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .opacity(1.0)
                .group_hover(grp2, |s| s.opacity(0.0))
                .child(ph),
        );
    }
    wrap.into_any_element()
}

/// Neutral surface placeholder shown over hidden media thumbnails until hovered.
pub fn masked_media_placeholder(pal: Palette, radius_px: f32, icon_px: f32) -> AnyElement {
    div()
        .size_full()
        .rounded(px(radius_px))
        .bg(pal.surface2)
        .border_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_center()
        .child(icon(IconKind::EyeOff, icon_px, pal.muted))
        .into_any_element()
}

/// Mask an outer avatar element (image or initials) with a neutral circular icon placeholder,
/// revealing on `hover_group` hover (or self-hover when `hover_group` is `None`).
pub fn mask_avatar_el(
    real_avatar: AnyElement,
    is_group: bool,
    size_px: f32,
    masked: bool,
    hover_group: Option<&str>,
    pal: Palette,
) -> AnyElement {
    if !masked {
        return real_avatar;
    }
    let grp: SharedString = match hover_group {
        Some(g) if !g.is_empty() => SharedString::from(g.to_string()),
        _ => SharedString::from("prv-av-self"),
    };
    let grp2 = grp.clone();
    let icon_kind = if is_group {
        IconKind::Users
    } else {
        IconKind::Shield
    };
    let icon_px = (size_px * 0.44).clamp(11.0, 24.0);

    let mut wrap = div()
        .relative()
        .size(px(size_px))
        .flex_shrink_0()
        .rounded_full();
    if hover_group.is_none_or(str::is_empty) {
        wrap = wrap.group("prv-av-self");
    }

    wrap.child(
        div()
            .size_full()
            .opacity(0.0)
            .group_hover(grp, |s| s.opacity(1.0))
            .child(real_avatar),
    )
    .child(
        div()
            .absolute()
            .inset_0()
            .rounded_full()
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_center()
            .opacity(1.0)
            .group_hover(grp2, |s| s.opacity(0.0))
            .child(icon(icon_kind, icon_px, pal.muted)),
    )
    .into_any_element()
}
