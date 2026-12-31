//! Root-layer popovers, context menus, quick-reaction bar, and message/reaction details.

mod details;
mod message;
mod msg_detail;
mod quick_react;
mod quick_react_catalog;
mod side_menu;
mod thread;

use std::rc::Rc;

use gpui::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, Global, Hsla, KeyDownEvent, MouseButton,
    SharedString, Window, div, px,
};
use zalo_content::color::parse_hex_rgb;
use zalo_content::preview::file_name_hint;
use zalo_domain::model as domain;
use zaly_state::{ActiveMenu, AppRegistry, OverlayStore, actions};

use crate::design::icons::{IconKind, icon_inherited};
use crate::design::theme::{Palette, hex};
use crate::design::tokens::{Elevation, Radius, TypeScale};
use crate::features::chat::bubbles::meta::{photo_caption_of_msg, poll_of};
use crate::features::chat::rows::is_system;

pub use details::render_reaction_detail;
pub use message::render_message_menu;
pub(crate) use msg_detail::msg_preview_summary;
pub use msg_detail::render_message_detail;
pub use quick_react::{QuickReactView, quick_bar_expanded_h};
pub use side_menu::render_side_context_menu;
pub use thread::{render_strangers_group_menu, render_thread_context_menu};

pub type HoverHandler = Box<dyn Fn(&bool, &mut Window, &mut App) + 'static>;

/// Stable message identity binding open `ActiveMenu::Message` / `ActiveMenu::QuickReact` popovers
/// so realtime prepends, deletes, or window trims cannot shift menu actions onto another message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MessageTargetKey {
    pub thread_id: String,
    pub msg_id: String,
    pub cli_id: String,
    pub ts: i64,
    pub sender_uid: String,
    pub kind: String,
    pub fallback_idx: usize,
}

impl MessageTargetKey {
    pub fn from_msg(thread_id: String, m: &domain::Message, idx: usize) -> Self {
        Self {
            thread_id,
            msg_id: m.id.clone(),
            cli_id: m.cli_id.clone(),
            ts: m.ts,
            sender_uid: m.sender_uid.clone(),
            kind: m.kind.clone(),
            fallback_idx: idx,
        }
    }

    pub fn from_app(idx: usize, cx: &App) -> Option<Self> {
        let reg = AppRegistry::get(cx);
        let s = reg.session.read(cx);
        if !s.logged_in || s.app_locked {
            return None;
        }
        let tid = reg.conversation.read(cx).active.clone()?;
        let msg = reg.chat.read(cx).messages.get(idx)?;
        Some(Self::from_msg(tid, msg, idx))
    }

    pub fn resolve_in_messages(
        &self,
        active_tid: Option<&str>,
        messages: &[domain::Message],
    ) -> Option<usize> {
        let tid = active_tid?;
        if tid != self.thread_id {
            return None;
        }
        if !self.msg_id.is_empty() {
            return messages.iter().position(|m| {
                m.id == self.msg_id
                    && (self.cli_id.is_empty() || m.cli_id.is_empty() || m.cli_id == self.cli_id)
            });
        }
        if !self.cli_id.is_empty() {
            return messages.iter().position(|m| {
                m.cli_id == self.cli_id && m.ts == self.ts && m.sender_uid == self.sender_uid
            });
        }
        if let Some(m) = messages.get(self.fallback_idx)
            && m.ts == self.ts
            && m.kind == self.kind
            && m.sender_uid == self.sender_uid
        {
            return Some(self.fallback_idx);
        }
        messages
            .iter()
            .position(|m| m.ts == self.ts && m.kind == self.kind && m.sender_uid == self.sender_uid)
    }

    pub fn resolve_idx(&self, cx: &App) -> Option<usize> {
        let reg = AppRegistry::get(cx);
        let s = reg.session.read(cx);
        if !s.logged_in || s.app_locked {
            return None;
        }
        let conv = reg.conversation.read(cx);
        let tid = conv.active.as_deref()?;
        if !conv.is_thread_unlocked(tid) {
            return None;
        }
        let ch = reg.chat.read(cx);
        self.resolve_in_messages(Some(tid), &ch.messages)
    }
}

#[derive(Default)]
struct ActiveMenuTargetGlobal {
    msg_target: Option<MessageTargetKey>,
    quick_react_target: Option<MessageTargetKey>,
    selected_text: Option<String>,
}

impl Global for ActiveMenuTargetGlobal {}

/// Open `ActiveMenu::Message` while binding `ActiveMenuTargetGlobal::msg_target` to the message ID.
pub(crate) fn open_message_menu(idx: usize, x: f64, y: f64, cx: &mut App) {
    open_message_menu_with_tile(idx, x, y, false, cx);
}

/// Open `ActiveMenu::Message` scoped to a single album tile (`single_tile: true`).
pub(crate) fn open_message_menu_single_tile(idx: usize, x: f64, y: f64, cx: &mut App) {
    open_message_menu_with_tile(idx, x, y, true, cx);
}

fn open_message_menu_with_tile(idx: usize, x: f64, y: f64, single_tile: bool, cx: &mut App) {
    let Some(target) = MessageTargetKey::from_app(idx, cx) else {
        return;
    };
    let selected_text = if single_tile {
        None
    } else {
        crate::features::chat::bubbles::current_selected_text_snapshot(idx, cx)
    };
    {
        let g = cx.default_global::<ActiveMenuTargetGlobal>();
        g.msg_target = Some(target);
        g.selected_text = selected_text;
    }
    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
        o.close_popovers();
        o.active_menu = Some(ActiveMenu::Message {
            idx,
            x,
            y,
            more: false,
            single_tile,
        });
        cx.notify();
    });
}

pub(super) fn active_menu_selected_text(cx: &App) -> Option<String> {
    cx.try_global::<ActiveMenuTargetGlobal>()
        .and_then(|g| g.selected_text.as_ref())
        .filter(|s| !s.trim().is_empty())
        .cloned()
}

/// Open `ActiveMenu::QuickReact` while binding `ActiveMenuTargetGlobal::quick_react_target` to the message ID.
pub(crate) fn open_quick_react_menu(msg_idx: usize, at: (f64, f64), cx: &mut App) {
    let Some(target) = MessageTargetKey::from_app(msg_idx, cx) else {
        return;
    };
    cx.default_global::<ActiveMenuTargetGlobal>()
        .quick_react_target = Some(target);
    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
        o.close_popovers();
        o.active_menu = Some(ActiveMenu::QuickReact {
            msg_idx,
            at,
            more_open: false,
        });
        cx.notify();
    });
}

pub(super) fn resolve_message_menu_target(
    idx: usize,
    cx: &mut App,
) -> Option<(usize, MessageTargetKey)> {
    let target = cx
        .try_global::<ActiveMenuTargetGlobal>()
        .and_then(|g| g.msg_target.clone())
        .or_else(|| {
            let t = MessageTargetKey::from_app(idx, cx)?;
            cx.default_global::<ActiveMenuTargetGlobal>().msg_target = Some(t.clone());
            Some(t)
        })?;
    let resolved = target.resolve_idx(cx)?;
    Some((resolved, target))
}

pub(super) fn resolve_quick_react_target(
    msg_idx: usize,
    cx: &mut App,
) -> Option<(usize, MessageTargetKey)> {
    let target = cx
        .try_global::<ActiveMenuTargetGlobal>()
        .and_then(|g| g.quick_react_target.clone())
        .or_else(|| {
            let t = MessageTargetKey::from_app(msg_idx, cx)?;
            cx.default_global::<ActiveMenuTargetGlobal>()
                .quick_react_target = Some(t.clone());
            Some(t)
        })?;
    let resolved = target.resolve_idx(cx)?;
    Some((resolved, target))
}

/// Check whether `ActiveMenu::QuickReact` is currently open for the message at `msg_idx`.
pub(super) fn is_quick_react_open_for(msg_idx: usize, cx: &App) -> bool {
    let active_idx = match AppRegistry::get(cx).overlay.read(cx).active_menu {
        Some(ActiveMenu::QuickReact { msg_idx, .. }) => msg_idx,
        _ => return false,
    };
    let Some(target) = cx
        .try_global::<ActiveMenuTargetGlobal>()
        .and_then(|g| g.quick_react_target.as_ref())
    else {
        return active_idx == msg_idx;
    };
    let Some(cur) = MessageTargetKey::from_app(msg_idx, cx) else {
        return false;
    };
    target.thread_id == cur.thread_id
        && target.msg_id == cur.msg_id
        && target.cli_id == cur.cli_id
        && target.ts == cur.ts
        && target.sender_uid == cur.sender_uid
}

pub const MENU_W: f64 = 244.0;
pub const SUB_W: f64 = 268.0;
pub const BAR_H: f64 = 40.0;
pub const EDGE: f64 = 8.0;
pub const ITEM_H: f64 = 30.0;
pub const SEP_H: f64 = 9.0;
pub const PAD_H: f64 = 12.0;

/// Estimated menu height based on item count and separator count.
pub fn menu_h(items: usize, seps: usize) -> f64 {
    PAD_H + items as f64 * ITEM_H + seps as f64 * SEP_H
}

/// Compute submenu position at the window root layer: offset 6px right (or flip left if overflowing)
/// and clamp vertically within `[EDGE, vh - sub_h - EDGE]`.
pub fn clamp_submenu_pos(
    menu_pos: (f64, f64),
    menu_w: f64,
    anchor_row_idx: usize,
    sub_size: (f64, f64),
    viewport: (f64, f64),
) -> (f32, f32, bool) {
    let (menu_x, menu_y) = menu_pos;
    let (sub_w, sub_h) = sub_size;
    let (vw, vh) = viewport;
    let gap = 6.0;
    let flip = menu_x + menu_w + gap + sub_w > vw - EDGE;
    let sub_x = if flip {
        (menu_x - sub_w - gap).max(EDGE)
    } else {
        (menu_x + menu_w + gap).min((vw - sub_w - EDGE).max(EDGE))
    };
    let anchor_y = menu_y + PAD_H * 0.5 + anchor_row_idx as f64 * ITEM_H;
    let sub_y = anchor_y.min((vh - sub_h - EDGE).max(EDGE)).max(EDGE);
    (sub_x as f32, sub_y as f32, flip)
}

pub(super) fn live_viewport(ov: &OverlayStore, window: &Window) -> (f64, f64) {
    let sz = window.viewport_size();
    let vw = f32::from(sz.width) as f64;
    let vh = f32::from(sz.height) as f64;
    if vw > 100.0 && vh > 100.0 {
        (vw, vh)
    } else if ov.viewport.0 > 100.0 && ov.viewport.1 > 100.0 {
        ov.viewport
    } else {
        (1280.0, 800.0)
    }
}

pub(super) fn parse_css_hex_color(raw: &str, fallback: Hsla) -> Hsla {
    parse_hex_rgb(raw).map(hex).unwrap_or(fallback)
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct MenuCtx {
    pub mine: bool,
    pub system: bool,
    pub group: bool,
    pub oa: bool,
    pub pending: bool,
    pub has_ids: bool,
    pub starred: bool,
    pub hidden: bool,
    pub has_reactions: bool,
    pub ocr_enabled: bool,
    pub selected_text: Option<String>,
    pub caption: String,
    pub media: Option<MediaMenu>,
    pub poll: Option<domain::PollInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaMenu {
    pub url: String,
    pub label: &'static str,
    pub name: String,
    pub savable: bool,
}

/// Compact context menu items omitting `reply`, `forward`, and `react` (already on hover bar).
pub fn menu_items(ctx: &MenuCtx) -> Vec<&'static str> {
    menu_items_for_tile(ctx, false, 1)
}

/// Context menu items supporting single-tile album menus (`forward` + single-tile `save` + `save_all`).
pub fn menu_items_for_tile(
    ctx: &MenuCtx,
    single_tile: bool,
    album_len: usize,
) -> Vec<&'static str> {
    let has_sel = ctx
        .selected_text
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if ctx.system {
        let mut out = Vec::new();
        if has_sel {
            out.push("copyselected");
        }
        out.extend(["copy", "detail"]);
        if ctx.has_ids && !ctx.pending {
            out.push("delete");
        }
        return out;
    }
    let mut out = Vec::new();
    if has_sel {
        out.push("copyselected");
    }
    out.push("copy");
    if !ctx.caption.trim().is_empty() {
        out.push("copycaption");
    }
    if single_tile && !ctx.oa {
        out.push("forward");
    }
    out.push("select");
    if ctx.poll.is_some() {
        out.push("copypoll");
    }
    if ctx.media.is_some() {
        out.extend(["open", "copylink"]);
        if ctx.ocr_enabled && ctx.media.as_ref().is_some_and(|m| m.label == "photo") {
            out.push("ocr");
        }
        if ctx.media.as_ref().is_some_and(|m| m.savable) {
            out.push("save");
            if single_tile && album_len > 1 {
                out.push("save_all");
            }
        }
    }
    if !ctx.oa && ctx.has_ids {
        out.push("pin");
    }
    out.push("star");
    if ctx.has_reactions {
        out.push("viewreact");
    }
    out.push("detail");
    out.push("more");
    if ctx.has_ids && !ctx.pending {
        out.push("delete");
    }
    out
}

/// Items in the "More Options" submenu.
pub fn more_items(ctx: &MenuCtx) -> Vec<&'static str> {
    let mut out = vec!["savedoc"];
    if !ctx.system {
        out.push("remind");
        out.push("hidemsg");
        out.push("trashmsg");
    }
    if ctx.mine && !ctx.oa && !ctx.system && ctx.has_ids && !ctx.pending {
        out.push("recall");
    }
    out
}

pub(super) fn build_menu_ctx(
    m: &domain::Message,
    thread: Option<&domain::Thread>,
    ocr_enabled: bool,
) -> MenuCtx {
    let media = media_menu_of(m);
    let caption = if media
        .as_ref()
        .is_some_and(|mm| matches!(mm.label, "photo" | "video"))
    {
        photo_caption_of_msg(m)
    } else {
        String::new()
    };
    MenuCtx {
        mine: m.mine,
        system: is_system(m),
        group: thread.is_some_and(|t| t.group),
        oa: thread.is_some_and(|t| t.oa),
        pending: m.pending,
        has_ids: !m.id.is_empty() && !m.cli_id.is_empty(),
        starred: m.starred,
        hidden: m.hidden,
        has_reactions: !m.reactions.is_empty(),
        ocr_enabled,
        selected_text: None,
        caption,
        media,
        poll: poll_of(m),
    }
}

pub fn media_menu_of(m: &domain::Message) -> Option<MediaMenu> {
    if let Some((id, _)) = m.sticker {
        let url = domain::sticker_url(id, 130);
        if !url.is_empty() {
            return Some(MediaMenu {
                url,
                label: "sticker",
                name: format!("sticker-{id}"),
                savable: true,
            });
        }
        return None;
    }
    let a = m.attachment.as_ref()?;
    let (label, savable) = match a.kind.as_str() {
        "image" | "gif" => ("photo", true),
        "video" => ("video", true),
        "file" => ("file", true),
        "voice" => ("voice", true),
        "link" => ("link", false),
        _ => return None,
    };
    let url = if a.kind == "link" {
        a.url.clone()
    } else {
        let orig = actions::chat_helpers::original_media_url(m);
        if orig.starts_with("https://") {
            orig
        } else {
            actions::chat_helpers::pick_media_url(m)
        }
    };
    if url.is_empty() || !url.starts_with("https://") {
        return None;
    }
    let name = media_file_name(a, label, &url);
    Some(MediaMenu {
        url,
        label,
        name,
        savable,
    })
}

fn is_bidi_or_spoof_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn sanitize_save_as_filename(raw: &str, fallback: &str) -> String {
    let mut base: String = raw
        .chars()
        .filter(|&c| !is_bidi_or_spoof_control(c))
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if (c as u32) < 0x20 || c == '\u{007F}' => '_',
            c => c,
        })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .replace("..", "__");

    if base.is_empty() {
        base = fallback.to_string();
    }
    let stem_upper = base
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        base = format!("_{base}");
    }
    if base.len() > 140 {
        if let Some((stem, ext)) = base.rsplit_once('.')
            && !ext.is_empty()
            && ext.len() <= 10
        {
            let max_stem = 140usize.saturating_sub(ext.len() + 1);
            let mut cut = stem.chars().take(max_stem).collect::<String>();
            if cut.is_empty() {
                cut = "file".to_string();
            }
            return format!("{cut}.{ext}");
        }
        return base.chars().take(140).collect();
    }
    base
}

fn media_file_name(a: &domain::Attachment, label: &str, url: &str) -> String {
    let t = a.title.trim();
    if !t.is_empty()
        && !crate::design::format::is_placeholder_text(t)
        && t.rsplit_once('.').is_some_and(|(b, e)| {
            !b.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric())
        })
    {
        return sanitize_save_as_filename(t, label);
    }
    let hint = file_name_hint(label, t, url);
    sanitize_save_as_filename(&hint, label)
}

pub(super) fn ctx_sep(pal: Palette) -> AnyElement {
    div()
        .w_full()
        .px(px(8.0))
        .py(px(4.0))
        .child(div().w_full().h(px(1.0)).bg(pal.line_soft))
        .into_any_element()
}

pub(super) struct CtxRowProps {
    pub id: ElementId,
    pub kind: IconKind,
    pub label: SharedString,
    pub danger: bool,
    pub has_chevron: bool,
    pub active: bool,
    pub pal: Palette,
    pub on_hover: Option<HoverHandler>,
}

pub(super) fn ctx_row(
    props: CtxRowProps,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let CtxRowProps {
        id,
        kind,
        label,
        danger,
        has_chevron,
        active,
        pal,
        on_hover,
    } = props;
    let fg = if danger {
        pal.danger_fg
    } else if active {
        pal.accent_fg
    } else {
        pal.text
    };
    let bg = if active {
        pal.accent_soft
    } else {
        gpui::transparent_black()
    };
    let hover_bg = if danger { pal.danger } else { pal.accent };
    let hover_fg = if danger { pal.white() } else { pal.accent_ink };
    let on_click = Rc::new(on_click);
    let on_key_cb = Rc::clone(&on_click);

    let mut row = div()
        .id(id)
        .role(Role::MenuItem)
        .aria_label(label.clone())
        .focusable()
        .tab_stop(true)
        .w_full()
        .min_h(px(28.0))
        .py(px(4.0))
        .px(px(8.0))
        .rounded(px(Radius::MENU_ITEM))
        .bg(bg)
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .active(move |s| s.bg(hover_bg).text_color(hover_fg).opacity(0.86))
        .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            let k = ev.keystroke.key.as_str();
            if (k == "enter" || k == "space")
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.platform
                && !ev.keystroke.modifiers.alt
            {
                cx.stop_propagation();
                on_key_cb(window, cx);
            }
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(icon_inherited(kind, 14.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(pal.fs(TypeScale::BODY))
                .font_weight(FontWeight::NORMAL)
                .truncate()
                .child(label),
        );

    if has_chevron {
        row = row.child(icon_inherited(IconKind::ChevronRight, 13.0));
    }
    if let Some(cb) = on_hover {
        row = row.on_hover(move |hovered, window, cx| cb(hovered, window, cx));
    }

    row.into_any_element()
}

pub(super) fn ctx_panel(x: f32, y: f32, w: f32, pal: Palette) -> Div {
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(w))
        .occlude()
        .p(px(5.0))
        .rounded(px(Radius::PANEL))
        .bg(pal.popover_bg)
        .border_1()
        .border_color(pal.border_strong)
        .shadow(Elevation::popover(pal.is_dark))
        .flex()
        .flex_col()
        .gap(px(1.0))
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
}

pub(super) fn popover_backdrop(
    id: &'static str,
    on_close: impl Fn(&mut Window, &mut App) + Clone + 'static,
) -> gpui::Stateful<Div> {
    let on_close_r = on_close.clone();
    div()
        .id(id)
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .occlude()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            on_close(window, cx);
        })
        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
            cx.stop_propagation();
            on_close_r(window, cx);
        })
}

pub(super) fn close_active_popovers(cx: &mut App) {
    crate::features::chat::bubbles::close_phone_popover(cx);
    crate::features::chat::bubbles::clear_selected_text_snapshot(cx);
    if cx.has_global::<ActiveMenuTargetGlobal>() {
        let g = cx.global_mut::<ActiveMenuTargetGlobal>();
        g.msg_target = None;
        g.quick_react_target = None;
        g.selected_text = None;
    }
    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
        o.close_popovers();
        cx.notify();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submenu_clamp_flips_left_near_right_edge() {
        let (sx, sy, flip) =
            clamp_submenu_pos((960.0, 420.0), MENU_W, 6, (SUB_W, 228.0), (1200.0, 700.0));
        assert!(flip);
        assert!((sx as f64) + SUB_W <= 960.0 + 0.01);
        assert!((sy as f64) + 228.0 <= 700.0 - EDGE + 0.01);
    }

    #[test]
    fn menu_1v1_and_oa_and_system_items() {
        let ctx = MenuCtx {
            mine: true,
            has_ids: true,
            ..Default::default()
        };
        let items = menu_items(&ctx);
        for req in ["copy", "select", "pin", "star", "detail", "more", "delete"] {
            assert!(items.contains(&req), "missing {req}");
        }
        for dedup in ["reply", "forward", "react"] {
            assert!(!items.contains(&dedup), "should not duplicate {dedup}");
        }
        assert!(more_items(&ctx).contains(&"remind"));
        assert!(more_items(&ctx).contains(&"recall"));

        let oa_ctx = MenuCtx {
            mine: true,
            oa: true,
            has_ids: true,
            ..Default::default()
        };
        assert!(!menu_items(&oa_ctx).contains(&"pin"));
        assert!(!menu_items(&oa_ctx).contains(&"forward"));
        assert!(!more_items(&oa_ctx).contains(&"recall"));

        let sys_ctx = MenuCtx {
            system: true,
            has_ids: true,
            ..Default::default()
        };
        assert_eq!(menu_items(&sys_ctx), vec!["copy", "detail", "delete"]);
    }

    #[test]
    fn message_target_key_re_resolves_across_shift_and_rejects_deleted_or_other_thread() {
        let mk = |id: &str, ts: i64| domain::Message {
            id: id.into(),
            cli_id: format!("c-{id}"),
            ts,
            sender_uid: "u1".into(),
            kind: "webchat".into(),
            ..Default::default()
        };
        let msgs = vec![mk("m1", 100), mk("m2", 200), mk("m3", 300)];
        let target = MessageTargetKey::from_msg("t1".into(), &msgs[1], 1);
        assert_eq!(target.resolve_in_messages(Some("t1"), &msgs), Some(1));

        let shifted = vec![mk("m2", 200), mk("m3", 300)];
        assert_eq!(target.resolve_in_messages(Some("t1"), &shifted), Some(0));

        assert_eq!(target.resolve_in_messages(Some("t2"), &shifted), None);
        let deleted = vec![mk("m3", 300)];
        assert_eq!(target.resolve_in_messages(Some("t1"), &deleted), None);
    }

    #[test]
    fn media_file_name_sanitizes_traversal_bidi_and_reserved_names() {
        let att = domain::Attachment {
            title: "../../\u{202E}invoice.pdf".into(),
            ..Default::default()
        };
        let clean = media_file_name(&att, "file", "https://cdn.zadn.vn/f.pdf");
        assert!(!clean.contains('/'));
        assert!(!clean.contains(".."));
        assert!(!clean.contains('\u{202E}'));
        assert!(clean.ends_with(".pdf"));

        let win_dev = domain::Attachment {
            title: "CON.txt".into(),
            ..Default::default()
        };
        assert_eq!(
            media_file_name(&win_dev, "file", "https://cdn.zadn.vn/con.txt"),
            "_CON.txt"
        );
    }

    #[test]
    fn single_tile_menu_exposes_forward_and_save_all_for_albums() {
        let ctx = MenuCtx {
            has_ids: true,
            media: Some(MediaMenu {
                url: "https://cdn.zdn.vn/p1.jpg".into(),
                label: "photo",
                name: "p1.jpg".into(),
                savable: true,
            }),
            ..Default::default()
        };
        let normal = menu_items_for_tile(&ctx, false, 4);
        assert!(!normal.contains(&"forward"));
        assert!(normal.contains(&"save"));
        assert!(!normal.contains(&"save_all"));

        let single = menu_items_for_tile(&ctx, true, 4);
        assert!(single.contains(&"forward"));
        assert!(single.contains(&"save"));
        assert!(single.contains(&"save_all"));
    }

    #[test]
    fn copycaption_appears_after_copy_only_when_photo_or_video_has_caption() {
        let mut msg = domain::Message {
            id: "m1".into(),
            cli_id: "c1".into(),
            kind: "chat.photo".into(),
            text: "Hello caption".into(),
            attachment: Some(domain::Attachment {
                kind: "image".into(),
                url: "https://cdn.zdn.vn/p1.jpg".into(),
                href: "https://cdn.zdn.vn/p1.jpg".into(),
                detail: "Hello caption".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let ctx_with_cap = build_menu_ctx(&msg, None, false);
        assert_eq!(ctx_with_cap.caption, "Hello caption");
        let items = menu_items(&ctx_with_cap);
        assert_eq!(&items[..2], &["copy", "copycaption"]);

        msg.text = "[Ảnh]".into();
        if let Some(ref mut att) = msg.attachment {
            att.detail.clear();
            att.title.clear();
        }
        let ctx_no_cap = build_menu_ctx(&msg, None, false);
        assert!(ctx_no_cap.caption.is_empty());
        assert!(!menu_items(&ctx_no_cap).contains(&"copycaption"));
    }

    #[test]
    fn copyselected_appears_immediately_above_copy_only_when_selected_text_non_empty() {
        let mut ctx = MenuCtx {
            has_ids: true,
            ..Default::default()
        };
        assert_eq!(menu_items(&ctx).first().copied(), Some("copy"));

        ctx.selected_text = Some("   ".into());
        assert!(!menu_items(&ctx).contains(&"copyselected"));

        ctx.selected_text = Some("selected slice".into());
        let items = menu_items(&ctx);
        assert_eq!(&items[..2], &["copyselected", "copy"]);
    }
}
