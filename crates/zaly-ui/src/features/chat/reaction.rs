//! Pure GPUI reaction UI layer for message bubbles:
//! - Zalo sprite glyph rendering via `media_bridge::request_emoji` with Unicode fallback.
//! - `render_reaction_pills`: aggregated reaction pill + corner quick-react button.
//! - `render_heart_bursts`: multi-particle floating reaction burst animations.
//! - `picker_placement`: pure popover anchor positioning helper.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, ElementId, FontWeight, Global, ImageSource,
    MouseButton, ObjectFit, SharedString, div, img, px,
};
use zalo_content::reaction::{
    can_send_reaction, my_reaction, norm_icon, reaction_people_with_lang, reaction_preview,
    reaction_total,
};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, PickerStore, actions};

use crate::design::format::{looks_unresolved_uid_name, resolve_person_identity};
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::request_emoji;
use crate::design::theme::{Palette, dark_palette, palette_of};
use crate::design::tokens::Elevation;

pub const PILL_POP_MS: u64 = 220;
pub const PICKER_W: f64 = 250.0;
pub const PICKER_H: f64 = 46.0;
pub const PICKER_EDGE: f64 = 8.0;
pub const PICKER_GAP: f64 = 8.0;

fn resolve_reaction_sprite_pos(norm: &str, cx: &App) -> Option<String> {
    let reg = AppRegistry::try_get(cx)?;
    reg.picker
        .read(cx)
        .reaction_sprite_pos(norm)
        .or_else(|| reg.emoji_pos(norm))
}

fn bounded_fallback_glyph(raw: &str) -> String {
    raw.trim().chars().take(4).collect()
}

fn render_fallback_unicode_glyph(norm: &str, size_px: f32) -> AnyElement {
    let raw_glyph = zalo_content::reaction::reaction_emoji(norm);
    let glyph = bounded_fallback_glyph(&raw_glyph);
    div()
        .size(px(size_px))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .text_size(px((size_px * 0.84).clamp(11.0, 22.0)))
        .line_height(px(size_px))
        .child(glyph)
        .into_any_element()
}

/// Render 1 reaction icon asynchronously off-thread via `media_bridge::request_emoji`.
pub fn render_reaction_glyph(code: &str, size_px: f32, cx: &mut App) -> AnyElement {
    let norm = norm_icon(code);
    if let Some(pos) = resolve_reaction_sprite_pos(norm, cx) {
        if let Some(cell) = request_emoji(&pos, cx) {
            return div()
                .size(px(size_px))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(
                    img(ImageSource::Render(cell))
                        .size(px(size_px))
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element();
        }
        let placeholder_bg = if let Some(reg) = AppRegistry::try_get(cx) {
            palette_of(reg.settings.read(cx)).neutral_tint(0.14, 0.10)
        } else {
            dark_palette().neutral_tint(0.14, 0.10)
        };
        return div()
            .size(px(size_px))
            .rounded_full()
            .bg(placeholder_bg)
            .flex_shrink_0()
            .into_any_element();
    }
    render_fallback_unicode_glyph(norm, size_px)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub x: f64,
    pub y: f64,
    pub flipped_up: bool,
}

/// Pure anchor + clamp + vertical flip placement for the reaction picker popover.
pub fn picker_placement(anchor: (f64, f64, f64, f64), vw: f64, vh: f64, mine: bool) -> Placement {
    let (ax, ay, aw, ah) = anchor;
    let w = PICKER_W.min((vw - 2.0 * PICKER_EDGE).max(1.0));
    let raw_x = if mine { ax + aw - w } else { ax };
    let x = raw_x.clamp(PICKER_EDGE, (vw - w - PICKER_EDGE).max(PICKER_EDGE));
    let below = ay + ah + PICKER_GAP;
    let fits_below = below + PICKER_H <= vh - PICKER_EDGE;
    let (y, flipped_up) = if fits_below {
        (below, false)
    } else {
        let above = ay - PICKER_H - PICKER_GAP;
        (
            above.clamp(PICKER_EDGE, (vh - PICKER_H - PICKER_EDGE).max(PICKER_EDGE)),
            true,
        )
    };
    Placement { x, y, flipped_up }
}

#[derive(Default)]
struct ReactionPillHoverGlobal {
    hovered_key: Option<String>,
    session_gen: u64,
    fetched_uids: HashMap<String, Instant>,
}

impl Global for ReactionPillHoverGlobal {}

const HOVER_PROFILE_RETRY_SECS: u64 = 20;

fn plan_hover_profile_fetch(
    session_gen: u64,
    missing_uids: Vec<String>,
    cx: &mut App,
) -> Vec<String> {
    if missing_uids.is_empty() {
        return Vec::new();
    }
    let g = cx.default_global::<ReactionPillHoverGlobal>();
    if g.session_gen != session_gen {
        g.session_gen = session_gen;
        g.fetched_uids.clear();
    }
    let now = Instant::now();
    if g.fetched_uids.len() > 256 {
        g.fetched_uids
            .retain(|_, ts| now.duration_since(*ts).as_secs() < HOVER_PROFILE_RETRY_SECS);
    }
    let mut batch = Vec::new();
    for uid in missing_uids {
        let due = g
            .fetched_uids
            .get(&uid)
            .map(|ts| now.duration_since(*ts).as_secs() >= HOVER_PROFILE_RETRY_SECS)
            .unwrap_or(true);
        if due {
            g.fetched_uids.insert(uid.clone(), now);
            batch.push(uid);
            if batch.len() >= 16 {
                break;
            }
        }
    }
    batch
}

fn is_pill_hovered(key: &str, cx: &App) -> bool {
    cx.try_global::<ReactionPillHoverGlobal>()
        .and_then(|g| g.hovered_key.as_deref())
        .is_some_and(|k| k == key)
}

fn set_pill_hovered(key: &str, hovered: bool, cx: &mut App) -> bool {
    let g = cx.default_global::<ReactionPillHoverGlobal>();
    if hovered {
        if g.hovered_key.as_deref() != Some(key) {
            g.hovered_key = Some(key.to_string());
            return true;
        }
    } else if g.hovered_key.as_deref() == Some(key) {
        g.hovered_key = None;
        return true;
    }
    false
}

/// Resolve deduplicated reactor display names (preferring `SocialStore.aliases`) for hover popover.
pub fn resolve_reactor_names(
    msg: &domain::Message,
    reg: &AppRegistry,
    lang: Lang,
    cx: &App,
) -> Vec<String> {
    let conv = reg.conversation.read(cx);
    let (peer_name, is_group) = conv
        .active_thread()
        .map(|th| (th.name.clone(), th.group))
        .unwrap_or_default();
    let my_uid = reg.session.read(cx).effective_uid().to_string();
    let aliases = &reg.social.read(cx).aliases;
    let extra_map = &reg.overlay.read(cx).react_profiles;

    let raw_people = reaction_people_with_lang(msg, &my_uid, &peer_name, is_group, lang);
    let mut out = Vec::with_capacity(raw_people.len());
    for p in raw_people {
        let uid = p.uid.trim();
        let display = if !uid.is_empty() && uid == my_uid {
            t(lang, "Bạn", "You").to_string()
        } else if !uid.is_empty()
            && let Some(alias) = aliases
                .get(uid)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && !looks_unresolved_uid_name(s, uid))
        {
            alias.to_string()
        } else {
            let (name, _) = resolve_person_identity(reg, uid, &p.name, extra_map, cx);
            let trimmed = name.trim();
            if trimmed.is_empty() || (!uid.is_empty() && looks_unresolved_uid_name(trimmed, uid)) {
                t(lang, "Thành viên", "Member").to_string()
            } else {
                trimmed.to_string()
            }
        };
        if !display.is_empty() && !out.contains(&display) {
            out.push(display);
        }
    }
    out
}

/// Pure hover gating helper: quick-react corner button is visible ONLY when hovering the bubble.
pub fn should_show_quick_react_button(can_react: bool, is_hovered: bool) -> bool {
    can_react && is_hovered
}

/// Render aggregated reaction pill row + bubble bottom-right quick-react button.
pub fn render_reaction_pills(
    msg_idx: usize,
    msg: &domain::Message,
    is_hovered: bool,
    pal: Palette,
    cx: &mut App,
) -> Option<(AnyElement, bool)> {
    let can_react = can_send_reaction(msg);
    let total = reaction_total(msg);
    let show_quick = should_show_quick_react_button(can_react, is_hovered);
    if total == 0 && !show_quick {
        return None;
    }

    let (lang, has_my_react) = {
        let reg = AppRegistry::get(cx);
        let uid = reg.session.read(cx).effective_uid().to_string();
        let mine_rx = my_reaction(&reg.chat.read(cx).messages, msg_idx, &uid).is_some();
        (reg.lang(cx), mine_rx)
    };

    let previews = reaction_preview(msg, 3);
    let mut row = div().relative().flex().items_center().gap(px(4.0));

    if total > 0 {
        let pill_bg = if pal.is_dark {
            pal.surface2
        } else {
            pal.white()
        };
        let pill_hover = pal.surface3;
        let pill_border = if has_my_react {
            pal.accent2
        } else {
            pal.border_strong
        };
        let pill_key = format!("rx-pill-{msg_idx}-{}", msg.ts);
        let pill_hovered = is_pill_hovered(&pill_key, cx);
        let pill_key_hov = pill_key.clone();
        let pill_id = ElementId::Name(SharedString::from(format!("rx-pill-{msg_idx}")));
        let mut pill = div()
            .id(pill_id)
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(3.0))
            .px(px(7.0))
            .py(px(2.5))
            .rounded_full()
            .bg(pill_bg)
            .border_1()
            .border_color(pill_border)
            .shadow_sm()
            .cursor_pointer()
            .hover(move |s| s.bg(pill_hover))
            .on_hover(move |hovered, _, cx| {
                if set_pill_hovered(&pill_key_hov, *hovered, cx) {
                    AppRegistry::cloned(cx).chat.update(cx, |_, cx| cx.notify());
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.close_popovers();
                    o.open_modal(ActiveModal::ReactDetail(msg_idx));
                    cx.notify();
                });
            });

        for code in previews {
            pill = pill.child(render_reaction_glyph(&code, 14.0, cx));
        }
        pill = pill.child(
            div()
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if has_my_react {
                    pal.accent_fg
                } else {
                    pal.text2
                })
                .child(total.to_string()),
        );
        let anim_pill: AnyElement = if pal.reduce_motion {
            pill.into_any_element()
        } else {
            pill.with_animation(
                ElementId::Name(SharedString::from(format!("rx-pop-{msg_idx}-{total}"))),
                Animation::new(Duration::from_millis(PILL_POP_MS))
                    .with_easing(gpui::ease_out_quint()),
                |el, delta| {
                    let lift = (1.0 - delta) * 4.0;
                    el.mb(px(lift))
                },
            )
            .into_any_element()
        };
        let mut pill_wrap = div().relative().child(anim_pill);
        if pill_hovered {
            let reg = AppRegistry::cloned(cx);
            let (names, missing_uids, session_gen, tid) = {
                let conv = reg.conversation.read(cx);
                let tid = conv.active.clone().unwrap_or_default();
                let (peer_name, is_group) = conv
                    .active_thread()
                    .map(|th| (th.name.clone(), th.group))
                    .unwrap_or_default();
                let sess = reg.session.read(cx);
                let my_uid = sess.effective_uid().to_string();
                let session_gen = sess.session_gen;
                let extra_map = &reg.overlay.read(cx).react_profiles;
                let mut missing = Vec::new();
                for p in reaction_people_with_lang(msg, &my_uid, &peer_name, is_group, lang) {
                    let uid = p.uid.trim();
                    if uid.is_empty() || uid == "0" || uid == my_uid {
                        continue;
                    }
                    let (name, _) = resolve_person_identity(&reg, uid, &p.name, extra_map, cx);
                    if looks_unresolved_uid_name(&name, uid) && !missing.iter().any(|u| u == uid) {
                        missing.push(uid.to_string());
                    }
                }
                let names = resolve_reactor_names(msg, &reg, lang, cx);
                (names, missing, session_gen, tid)
            };
            if !missing_uids.is_empty() {
                let batch = plan_hover_profile_fetch(session_gen, missing_uids, cx);
                if !batch.is_empty() {
                    let msg_k = if !msg.id.is_empty() {
                        msg.id.as_str()
                    } else {
                        msg.cli_id.as_str()
                    };
                    let fetch_key = format!("hover:{tid}:{session_gen}:{msg_k}:{}", batch.len());
                    actions::reaction::load_reaction_profiles(fetch_key, batch, cx);
                }
            }
            if !names.is_empty() {
                let max_show = 7usize;
                let extra = names.len().saturating_sub(max_show);
                let mut pop = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "rx-hover-pop-{msg_idx}"
                    ))))
                    .absolute()
                    .bottom_full()
                    .mb(px(5.0))
                    .when(msg.mine, |d| d.right_0())
                    .when(!msg.mine, |d| d.left_0())
                    .min_w(px(120.0))
                    .max_w(px(210.0))
                    .px(px(9.0))
                    .py(px(6.0))
                    .rounded(px(9.0))
                    .bg(pal.popover_bg)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow(Elevation::popover(pal.is_dark))
                    .flex()
                    .flex_col()
                    .gap(px(2.0));
                for name in names.into_iter().take(max_show) {
                    pop = pop.child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .truncate()
                            .child(name),
                    );
                }
                if extra > 0 {
                    let more_lbl = if lang.is_en() {
                        format!("+{extra} more")
                    } else {
                        format!("+{extra} người khác")
                    };
                    pop = pop.child(
                        div()
                            .text_size(pal.fs(11.0))
                            .text_color(pal.muted)
                            .child(more_lbl),
                    );
                }
                pill_wrap = pill_wrap.child(gpui::deferred(pop).with_priority(30));
            }
        }
        row = row.child(pill_wrap);
    }

    if show_quick {
        let btn_id = ElementId::Name(SharedString::from(format!("rx-quick-{msg_idx}")));
        let btn_bg = if pal.is_dark {
            pal.surface2
        } else {
            pal.white()
        };
        let btn_hover = pal.surface3;
        let btn_border = pal.border_strong;

        let quick_btn = div()
            .id(btn_id)
            .size(px(23.0))
            .rounded_full()
            .bg(btn_bg)
            .border_1()
            .border_color(btn_border)
            .shadow_sm()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(btn_hover))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let qc = AppRegistry::get(cx)
                    .settings
                    .read(cx)
                    .quick_react_code
                    .clone();
                let icon_code = if qc.trim().is_empty() {
                    "/-heart".to_string()
                } else {
                    qc
                };
                actions::reaction::send_quick_reaction(msg_idx, icon_code, cx);
            })
            .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                cx.stop_propagation();
                let x = f32::from(ev.position.x) as f64;
                let y = f32::from(ev.position.y) as f64;
                crate::features::overlays::menus::open_quick_react_menu(msg_idx, (x, y), cx);
            })
            .child(icon(IconKind::Smile, 13.0, pal.muted));

        row = row.child(quick_btn);
    }

    Some((row.into_any_element(), total > 0))
}

#[inline]
fn burst_hash(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

#[inline]
fn burst_unit(seq: u64, salt: u64) -> f32 {
    let h = burst_hash(seq.wrapping_mul(31).wrapping_add(salt));
    ((h & 0xffff) as f32) / 65535.0
}

/// Render multi-particle floating reaction burst animations.
pub fn render_heart_bursts(
    msg: &domain::Message,
    pal: Palette,
    cx: &mut App,
) -> Option<AnyElement> {
    if pal.reduce_motion {
        return None;
    }
    let bursts: Vec<(u64, String)> = {
        let chat = AppRegistry::get(cx).chat.read(cx);
        if chat.heart_bursts.is_empty() {
            return None;
        }
        chat.heart_bursts
            .iter()
            .filter(|b| {
                (!msg.id.is_empty() && b.msg_key == msg.id)
                    || (!msg.cli_id.is_empty() && b.msg_key == msg.cli_id)
            })
            .map(|b| (b.seq, b.icon.clone()))
            .collect()
    };

    if bursts.is_empty() {
        return None;
    }

    let mut stage = div()
        .absolute()
        .right(px(-14.0))
        .bottom(px(6.0))
        .w(px(140.0))
        .h(px(136.0));

    for (seq, code) in bursts.into_iter().take(18) {
        let u_size = burst_unit(seq, 1);
        let u_dur = burst_unit(seq, 2);
        let u_x0 = burst_unit(seq, 3);
        let u_drift = burst_unit(seq, 4);
        let u_amp = burst_unit(seq, 5);
        let u_height = burst_unit(seq, 6);
        let u_phase = burst_unit(seq, 7);
        let shape = burst_hash(seq ^ 0x55aa) % 4;

        let glyph_sz = (15.0 + u_size * 11.0).round();
        let dur_ms = (660.0 + u_dur * 500.0) as u64;
        let start_x = 18.0 + u_x0 * 44.0;
        let drift_x = (u_drift - 0.5) * 68.0;
        let sway_amp = 6.0 + u_amp * 14.0;
        let max_y = 66.0 + u_height * 54.0;
        let phase = u_phase * std::f32::consts::TAU;

        let glyph = render_reaction_glyph(&code, glyph_sz, cx);
        let animated = div().absolute().child(glyph).with_animation(
            ElementId::Name(SharedString::from(format!("rx-burst-anim-{seq}"))),
            Animation::new(Duration::from_millis(dur_ms)).with_easing(gpui::ease_out_quint()),
            move |el, delta| {
                let y = match shape {
                    1 => (delta.powf(0.82)) * max_y,
                    2 => delta * max_y * 1.06,
                    _ => delta * max_y,
                };
                let dx = match shape {
                    0 => drift_x * delta + (delta * std::f32::consts::TAU + phase).sin() * sway_amp,
                    1 => {
                        drift_x * delta.sqrt()
                            + (delta * std::f32::consts::PI).sin() * sway_amp * 0.85
                    }
                    2 => {
                        drift_x * delta * 0.7
                            + (delta * std::f32::consts::TAU * 1.65 + phase).sin()
                                * sway_amp
                                * (1.0 - delta * 0.35)
                    }
                    _ => {
                        drift_x * delta * 1.15
                            + (delta * std::f32::consts::TAU * 0.85 + phase).cos() * sway_amp * 0.65
                    }
                };
                let x_right = (start_x + dx).clamp(0.0, 114.0);
                let opacity = if delta < 0.16 {
                    (delta / 0.16).clamp(0.15, 1.0)
                } else if delta < 0.62 {
                    1.0
                } else {
                    (1.0 - (delta - 0.62) / 0.38).clamp(0.0, 1.0)
                };
                el.right(px(x_right)).bottom(px(y)).opacity(opacity)
            },
        );
        stage = stage.child(animated);
    }

    Some(stage.into_any_element())
}

/// Pure helper verifying `PickerStore` sprite position priming & lookup.
pub fn prime_and_lookup_sprite(
    store: &mut PickerStore,
    entries: &[domain::EmojiEntry],
    code: &str,
) -> Option<String> {
    store.prime_reaction_positions(entries);
    store.reaction_sprite_pos(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_below_and_left_aligned_for_incoming_message() {
        let p = picker_placement((100.0, 300.0, 120.0, 40.0), 1200.0, 800.0, false);
        assert_eq!((p.x, p.y.round() as i32), (100.0, 348));
        assert!(!p.flipped_up);
    }

    #[test]
    fn right_aligns_popover_for_outgoing_message() {
        let p = picker_placement((1000.0, 300.0, 120.0, 40.0), 1200.0, 800.0, true);
        assert_eq!(p.x, 1000.0 + 120.0 - PICKER_W);
        assert!(!p.flipped_up);
    }

    #[test]
    fn clamps_left_and_right_viewport_edges() {
        let p = picker_placement((-40.0, 300.0, 60.0, 40.0), 1200.0, 800.0, false);
        assert_eq!(p.x, PICKER_EDGE);
        let p = picker_placement((1180.0, 300.0, 40.0, 40.0), 1200.0, 800.0, true);
        assert_eq!(p.x, (1200.0 - PICKER_W - PICKER_EDGE).max(PICKER_EDGE));
    }

    #[test]
    fn flips_upward_when_insufficient_space_below() {
        let p = picker_placement((100.0, 770.0, 120.0, 40.0), 1200.0, 800.0, false);
        assert!(p.flipped_up);
        assert_eq!(
            p.y.round() as i32,
            (770.0 - PICKER_H - PICKER_GAP).round() as i32
        );
    }

    #[test]
    fn registry_stores_normalized_positions_and_filters_codes() {
        let e = |code: &str, pos: &str| domain::EmojiEntry {
            code: code.to_string(),
            pos: pos.to_string(),
            index: 0,
        };
        let mut store = PickerStore::default();
        store.reaction_sprite_positions.clear();
        let entries = [
            e(" :-(( ", "10% 20%"),
            e("/-heart", "30% 40%"),
            e(":party:", "99% 99%"),
            e(":o", ""),
        ];
        assert_eq!(
            prime_and_lookup_sprite(&mut store, &entries, ":-(( ").as_deref(),
            Some("10% 20%")
        );
        assert_eq!(
            store.reaction_sprite_pos("/-heart").as_deref(),
            Some("30% 40%")
        );
        assert_eq!(store.reaction_sprite_pos(":party:"), None);
        assert_eq!(store.reaction_sprite_pos(""), None);
    }

    #[test]
    fn quick_react_button_only_visible_when_hovered_and_can_react() {
        assert!(!should_show_quick_react_button(false, false));
        assert!(!should_show_quick_react_button(false, true));
        assert!(!should_show_quick_react_button(true, false));
        assert!(should_show_quick_react_button(true, true));
    }
}
