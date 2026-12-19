//! Personal quick-reaction floating bar and expanded unrestricted emoji reaction picker.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Context, ElementId, Entity, FontWeight,
    MouseButton, ScrollHandle, SharedString, Subscription, Window, div, point, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use zalo_content::reaction::{canonical_reaction_icon, my_reaction, official_reaction_code};
use zalo_content::shortcode::lookup_shortcode;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveMenu, AppRegistry, actions};

use crate::design::format::clamp_popover_pos;
use crate::design::icons::{IconKind, icon};
use crate::design::theme::{Palette, palette_of};
use crate::features::chat::reaction::render_reaction_glyph;

use super::quick_react_catalog::{
    CatalogGridItem, EXPANDED_GRID_MAX_H, EmojiGridProps, OFFICIAL_REACTION_CATALOG, QuickReactTab,
    build_catalog_items, render_emoji_grid_scroll,
};
use super::{
    BAR_H, EDGE, MessageTargetKey, close_active_popovers, live_viewport, popover_backdrop,
    resolve_quick_react_target,
};

/// Compute expanded quick-react popover height from the personal bar item count.
pub fn quick_bar_expanded_h(bar_count: usize) -> f64 {
    let chips_rows = bar_count.max(1).div_ceil(4);
    let chips_h = chips_rows as f64 * 32.0 + chips_rows.saturating_sub(1) as f64 * 6.0;
    54.0 + 40.0 + 36.0 + chips_h + 12.0 + EXPANDED_GRID_MAX_H
}

#[derive(Clone)]
struct DragQuickReact {
    index: usize,
    code: String,
    pal: Palette,
}

struct DragQuickReactGhost {
    code: String,
    pal: Palette,
}

impl gpui::Render for DragQuickReactGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .size(px(40.0))
            .rounded_full()
            .bg(self.pal.glass)
            .border_2()
            .border_color(self.pal.accent)
            .shadow_lg()
            .flex()
            .items_center()
            .justify_center()
            .child(render_reaction_glyph(&self.code, 24.0, cx))
    }
}

/// Stateful GPUI overlay controller for the quick-reaction bar and unrestricted emoji picker.
pub struct QuickReactView {
    search_input: Entity<InputState>,
    scroll_handle: ScrollHandle,
    active_tab: QuickReactTab,
    customize_bar: bool,
    query: String,
    cached_grid_key: Option<(QuickReactTab, String, bool, usize, usize)>,
    cached_grid_items: Vec<CatalogGridItem>,
    last_msg_target: Option<MessageTargetKey>,
    last_more_open: bool,
    last_lang_en: bool,
    _subs: Vec<Subscription>,
}

impl QuickReactView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let ph = Self::input_placeholder(lang);
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(ph));

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            move |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.query = input.read(cx).value().to_string();
                    this.scroll_handle.set_offset(point(px(0.0), px(0.0)));
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    let raw = input.read(cx).value().to_string();
                    this.submit_custom_input(&raw, window, cx);
                }
                _ => {}
            },
        ));

        Self {
            search_input,
            scroll_handle: ScrollHandle::new(),
            active_tab: QuickReactTab::Official,
            customize_bar: false,
            query: String::new(),
            cached_grid_key: None,
            cached_grid_items: Vec::new(),
            last_msg_target: None,
            last_more_open: false,
            last_lang_en: lang.is_en(),
            _subs: subs,
        }
    }

    fn input_placeholder(lang: Lang) -> &'static str {
        t(
            lang,
            "Tìm emoji hoặc dán emoji bất kỳ (vd: 🫡)…",
            "Search or paste any emoji (e.g. 🫡)…",
        )
    }

    fn resolve_custom_submit_code(raw: &str, cx: &App) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if official_reaction_code(trimmed).is_some()
            || matches!(
                trimmed.to_ascii_lowercase().as_str(),
                "/-beer" | "/-coffee" | "/-cake" | "/-clap" | "/-dig"
            )
        {
            return Some(canonical_reaction_icon(trimmed).into_owned());
        }
        if !trimmed.is_ascii() {
            return Some(canonical_reaction_icon(trimmed).into_owned());
        }
        let reg = AppRegistry::get(cx);
        if trimmed.starts_with(':')
            && trimmed.ends_with(':')
            && let Some(pos) = reg.emoji_pos(trimmed)
        {
            let resolved = reg.resolve_picker_insert(trimmed, &pos);
            if !resolved.is_ascii() {
                return Some(canonical_reaction_icon(&resolved).into_owned());
            }
        }
        if let Some(uni) = lookup_shortcode(trimmed) {
            return Some(canonical_reaction_icon(&uni).into_owned());
        }
        let colon = format!(":{}:", trimmed.to_ascii_lowercase());
        if let Some(pos) = reg.emoji_pos(&colon) {
            let resolved = reg.resolve_picker_insert(&colon, &pos);
            if !resolved.is_ascii() {
                return Some(canonical_reaction_icon(&resolved).into_owned());
            }
        }
        None
    }

    fn submit_custom_input(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        let raw_idx = match AppRegistry::get(cx).overlay.read(cx).active_menu {
            Some(ActiveMenu::QuickReact { msg_idx, .. }) => msg_idx,
            _ => return,
        };
        let target = if self.customize_bar {
            None
        } else {
            let Some((_, target)) = resolve_quick_react_target(raw_idx, cx) else {
                close_active_popovers(cx);
                return;
            };
            Some(target)
        };
        let Some(code) = Self::resolve_custom_submit_code(raw, cx) else {
            let reg = AppRegistry::cloned(cx);
            let lang = reg.lang(cx);
            reg.show_toast(
                t(
                    lang,
                    "Hãy dán một emoji hợp lệ hoặc chọn từ danh sách",
                    "Paste a valid emoji or pick one from the catalog",
                ),
                false,
                cx,
            );
            return;
        };
        self.query.clear();
        self.search_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        if self.customize_bar {
            actions::reaction::toggle_personal_quick_react(code, cx);
        } else if let Some(target) = target {
            let resolved = target.resolve_idx(cx);
            close_active_popovers(cx);
            if let Some(msg_idx) = resolved {
                actions::reaction::pick_reaction(msg_idx, code, cx);
            }
        }
    }

    pub fn render_bar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reg = AppRegistry::cloned(cx);
        let menu_info = match reg.overlay.read(cx).active_menu {
            Some(ActiveMenu::QuickReact {
                msg_idx,
                at,
                more_open,
            }) => resolve_quick_react_target(msg_idx, cx)
                .map(|(resolved_idx, target)| (resolved_idx, target, at, more_open)),
            _ => None,
        };
        let Some((idx, target, (raw_x, raw_y), more_open)) = menu_info else {
            if self.last_msg_target.is_some()
                || self.customize_bar
                || !self.query.is_empty()
                || self.cached_grid_key.is_some()
            {
                self.last_msg_target = None;
                self.last_more_open = false;
                self.customize_bar = false;
                self.query.clear();
                self.cached_grid_key = None;
                self.cached_grid_items.clear();
            }
            return None;
        };

        let lang = reg.lang(cx);
        if lang.is_en() != self.last_lang_en {
            self.last_lang_en = lang.is_en();
            let ph = Self::input_placeholder(lang);
            self.search_input
                .update(cx, |inp, cx| inp.set_placeholder(ph, window, cx));
        }

        if self.last_msg_target.as_ref() != Some(&target) || (more_open && !self.last_more_open) {
            self.last_msg_target = Some(target.clone());
            self.last_more_open = more_open;
            self.customize_bar = false;
            self.active_tab = QuickReactTab::Official;
            self.query.clear();
            self.cached_grid_key = None;
            self.cached_grid_items.clear();
            self.search_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
            self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
        } else {
            self.last_more_open = more_open;
        }

        if more_open {
            let (entries_len, sprite_pos_len) = {
                let picker = reg.picker.read(cx);
                (
                    picker.emoji_entries.len(),
                    picker.reaction_sprite_positions.len(),
                )
            };
            let cache_key = (
                self.active_tab,
                self.query.clone(),
                lang.is_en(),
                entries_len,
                sprite_pos_len,
            );
            if self.cached_grid_key.as_ref() != Some(&cache_key) {
                let picker = reg.picker.read(cx);
                self.cached_grid_items = build_catalog_items(
                    self.active_tab,
                    &self.query,
                    lang,
                    &picker.emoji_entries,
                    &picker.reaction_sprite_positions,
                );
                self.cached_grid_key = Some(cache_key);
            }
        }

        render_quick_react_card(
            QuickReactRenderParams {
                idx,
                target,
                raw_x,
                raw_y,
                more_open,
                lang,
                window,
            },
            Some(QuickReactExpandedCtx {
                search_input: &self.search_input,
                scroll_handle: &self.scroll_handle,
                active_tab: self.active_tab,
                customize_bar: self.customize_bar,
                cached_items: &self.cached_grid_items,
                view: cx.entity().clone(),
            }),
            cx,
        )
    }
}

struct QuickReactRenderParams<'a> {
    idx: usize,
    target: MessageTargetKey,
    raw_x: f64,
    raw_y: f64,
    more_open: bool,
    lang: Lang,
    window: &'a Window,
}

struct QuickReactExpandedCtx<'a> {
    search_input: &'a Entity<InputState>,
    scroll_handle: &'a ScrollHandle,
    active_tab: QuickReactTab,
    customize_bar: bool,
    cached_items: &'a [CatalogGridItem],
    view: Entity<QuickReactView>,
}

/// Stateless fallback entry point preserving `menus::render_quick_react_bar` export compatibility.
pub fn render_quick_react_bar(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let reg = AppRegistry::cloned(cx);
    let (raw_idx, (raw_x, raw_y), more_open) = match reg.overlay.read(cx).active_menu {
        Some(ActiveMenu::QuickReact {
            msg_idx,
            at,
            more_open,
        }) => (msg_idx, at, more_open),
        _ => return None,
    };
    let (idx, target) = resolve_quick_react_target(raw_idx, cx)?;
    let lang = reg.lang(cx);
    render_quick_react_card(
        QuickReactRenderParams {
            idx,
            target,
            raw_x,
            raw_y,
            more_open,
            lang,
            window,
        },
        None,
        cx,
    )
}

fn render_quick_react_card(
    params: QuickReactRenderParams<'_>,
    expanded: Option<QuickReactExpandedCtx<'_>>,
    cx: &mut App,
) -> Option<AnyElement> {
    let QuickReactRenderParams {
        idx,
        target,
        raw_x,
        raw_y,
        more_open,
        lang,
        window,
    } = params;

    let reg = AppRegistry::cloned(cx);
    let (pal, vp, mine_reacted, is_mine_msg, in_lightbox, info_w, personal_bar, active_spam) = {
        let ov = reg.overlay.read(cx);
        let ch = reg.chat.read(cx);
        let my_uid = reg.session.read(cx).effective_uid().to_string();
        let mine_reacted = my_reaction(&ch.messages, idx, &my_uid).is_some();
        let is_mine_msg = ch.messages.get(idx).is_some_and(|m| m.mine);
        let in_lightbox = ov.lightbox.is_some();
        let info_w = if reg.info.read(cx).show_info {
            300.0
        } else {
            0.0
        };
        let s = reg.settings.read(cx);
        let personal_bar = if s.shell_settings.quick_react_bar.is_empty() {
            domain::default_quick_react_bar()
        } else {
            s.shell_settings.quick_react_bar.clone()
        };
        (
            palette_of(s),
            live_viewport(ov, window),
            mine_reacted,
            is_mine_msg,
            in_lightbox,
            info_w,
            personal_bar,
            s.quick_react_code.clone(),
        )
    };

    let bar_len = personal_bar.len();
    let bar_w = if more_open {
        372.0_f64.max(bar_len as f64 * 40.0 + if mine_reacted { 96.0 } else { 62.0 })
    } else {
        (bar_len as f64 * 40.0 + if mine_reacted { 96.0 } else { 62.0 }).max(248.0)
    };
    let compact_h = BAR_H + 14.0;
    let bar_h = if more_open {
        quick_bar_expanded_h(bar_len).min((vp.1 - 2.0 * EDGE).max(280.0))
    } else {
        compact_h
    };
    let chat_right_edge = (vp.0 - info_w - 18.0).max(EDGE + bar_w);
    let chat_left_edge = if vp.0 < 760.0 {
        60.0 + 260.0 + 48.0
    } else {
        60.0 + 310.0 + 48.0
    };
    let desired_x = if in_lightbox {
        raw_x - bar_w * 0.5
    } else if is_mine_msg {
        chat_right_edge - bar_w
    } else {
        (raw_x - bar_w * 0.22)
            .max(chat_left_edge)
            .min(chat_right_edge - bar_w)
    };
    let anchor_h = if more_open { bar_h } else { compact_h };
    let desired_y = if raw_y < EDGE + anchor_h + 12.0 {
        raw_y + 28.0
    } else {
        raw_y - anchor_h - 10.0
    };
    let (bx, by) = clamp_popover_pos(desired_x, desired_y, bar_w, bar_h, vp);

    let customize_mode = expanded.as_ref().is_some_and(|e| e.customize_bar);
    let mut top_row = div().flex().items_center().justify_center().gap(px(4.0));
    for (i, code) in personal_bar.iter().enumerate() {
        let is_def = canonical_reaction_icon(code) == canonical_reaction_icon(&active_spam);
        let c_pick = code.clone();
        let c_def = code.clone();
        let c_rm = code.clone();
        let drag_payload = DragQuickReact {
            index: i,
            code: code.clone(),
            pal,
        };

        let btn = div()
            .id(SharedString::from(format!("qr-btn-{i}")))
            .size(px(36.0))
            .rounded_full()
            .bg(if is_def {
                pal.accent_soft
            } else {
                gpui::transparent_black()
            })
            .border_2()
            .border_color(if is_def {
                pal.accent
            } else {
                gpui::transparent_black()
            })
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| {
                s.bg(if is_def {
                    pal.accent_alpha(if pal.is_dark { 0.26 } else { 0.16 })
                } else {
                    pal.surface3
                })
            })
            .on_drag(drag_payload, |drag, _, _, cx| {
                cx.new(|_| DragQuickReactGhost {
                    code: drag.code.clone(),
                    pal: drag.pal,
                })
            })
            .drag_over::<DragQuickReact>(move |s, _, _, _| {
                s.bg(pal.accent_soft).border_2().border_color(pal.accent2)
            })
            .on_drop::<DragQuickReact>(move |drag, _, cx| {
                if drag.index != i {
                    actions::reaction::reorder_personal_quick_react(drag.index, i, cx);
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                cx.stop_propagation();
                actions::reaction::set_quick_react_default_only(c_def.clone(), cx);
            })
            .on_click({
                let target_pick = target.clone();
                move |_, _, cx| {
                    cx.stop_propagation();
                    let resolved = target_pick.resolve_idx(cx);
                    close_active_popovers(cx);
                    if let Some(msg_idx) = resolved {
                        actions::reaction::pick_reaction(msg_idx, c_pick.clone(), cx);
                    }
                }
            })
            .child(render_reaction_glyph(code, 22.0, cx));

        let mut slot = div().relative().size(px(36.0)).flex_shrink_0().child(btn);
        if more_open && customize_mode && bar_len > 1 {
            slot = slot.child(
                div()
                    .id(SharedString::from(format!("qr-top-rm-{i}")))
                    .role(accesskit::Role::Button)
                    .aria_label("Remove reaction")
                    .absolute()
                    .top(px(-5.0))
                    .right(px(-5.0))
                    .size(px(20.0))
                    .rounded_full()
                    .bg(pal.danger)
                    .border_1()
                    .border_color(pal.glass)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::reaction::toggle_personal_quick_react(c_rm.clone(), cx);
                    })
                    .child(icon(IconKind::Close, 8.5, pal.white())),
            );
        }
        top_row = top_row.child(slot);
    }

    let ov_more = reg.overlay.clone();
    top_row = top_row
        .child(div().w(px(1.0)).h(px(20.0)).mx(px(3.0)).bg(pal.border))
        .child(
            div()
                .id("qr-toggle-more")
                .size(px(32.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(if more_open {
                    pal.accent_soft
                } else {
                    pal.surface2
                })
                .border_1()
                .border_color(if more_open { pal.accent } else { pal.border })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    ov_more.update(cx, |o, cx| {
                        if let Some(ActiveMenu::QuickReact { more_open, .. }) = &mut o.active_menu {
                            *more_open = !*more_open;
                            cx.notify();
                        }
                    });
                })
                .child(icon(
                    if more_open {
                        IconKind::ChevronUp
                    } else {
                        IconKind::Plus
                    },
                    14.0,
                    if more_open { pal.accent_fg } else { pal.text2 },
                )),
        );

    if mine_reacted {
        top_row = top_row.child(
            div()
                .id("qr-remove-mine")
                .size(px(32.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.10 }))
                .border_1()
                .border_color(pal.danger_alpha(0.28))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(pal.danger_alpha(0.24)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click({
                    let target_rm = target.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        let resolved = target_rm.resolve_idx(cx);
                        close_active_popovers(cx);
                        if let Some(msg_idx) = resolved {
                            actions::reaction::react_to(msg_idx, String::new(), cx);
                        }
                    }
                })
                .child(icon(IconKind::Close, 13.0, pal.danger_fg)),
        );
    }

    let mut card = div()
        .absolute()
        .left(px(bx))
        .top(px(by))
        .w(px(bar_w as f32))
        .occlude()
        .p(px(8.0))
        .rounded(px(if more_open { 14.0 } else { 24.0 }))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.border_strong)
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(top_row);

    if more_open {
        card = render_expanded_section(
            card,
            ExpandedSectionProps {
                target: &target,
                lang,
                pal,
                personal_bar: &personal_bar,
                expanded,
                reg: &reg,
            },
            cx,
        );
    }

    let anim_card: AnyElement = if pal.reduce_motion {
        card.into_any_element()
    } else {
        card.with_animation(
            ElementId::Name(SharedString::from(format!("qr-bar-in-{idx}-{more_open}"))),
            Animation::new(Duration::from_millis(140)).with_easing(gpui::ease_out_quint()),
            |el, delta| el.opacity(delta).mt(px((1.0 - delta) * 8.0)),
        )
        .into_any_element()
    };

    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .child(popover_backdrop("quick-react-backdrop", move |_, cx| {
                close_active_popovers(cx);
            }))
            .child(anim_card)
            .into_any_element(),
    )
}

struct ExpandedSectionProps<'a> {
    target: &'a MessageTargetKey,
    lang: Lang,
    pal: Palette,
    personal_bar: &'a [String],
    expanded: Option<QuickReactExpandedCtx<'a>>,
    reg: &'a AppRegistry,
}

fn render_expanded_section(
    mut card: gpui::Div,
    props: ExpandedSectionProps<'_>,
    cx: &mut App,
) -> gpui::Div {
    let ExpandedSectionProps {
        target,
        lang,
        pal,
        personal_bar,
        expanded,
        reg,
    } = props;
    let (active_tab, customize_bar) = expanded
        .as_ref()
        .map(|e| (e.active_tab, e.customize_bar))
        .unwrap_or((QuickReactTab::Official, false));

    if let Some(ref exp) = expanded {
        let view_send = exp.view.clone();
        let search_row = div()
            .w_full()
            .pt(px(8.0))
            .border_t_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(Input::new(exp.search_input).small().cleanable(true)),
            )
            .child(
                div()
                    .id("qr-custom-send")
                    .h(px(28.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(pal.accent)
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent_ink)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        view_send.update(cx, |this, cx| {
                            let raw = this.search_input.read(cx).value().to_string();
                            this.submit_custom_input(&raw, window, cx);
                        });
                    })
                    .child(t(lang, "Gửi", "Send")),
            );
        card = card.child(search_row);
    }

    let mut controls_row = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0));

    let mut tabs_row = div().flex().items_center().gap(px(4.0));
    if let Some(ref exp) = expanded {
        let view_off = exp.view.clone();
        let view_all = exp.view.clone();
        let off_on = active_tab == QuickReactTab::Official;
        let all_on = active_tab == QuickReactTab::AllEmojis;
        tabs_row = tabs_row
            .child(
                div()
                    .id("qr-tab-official")
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .bg(if off_on {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if off_on { pal.accent } else { pal.border })
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if off_on { pal.accent_fg } else { pal.text2 })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_off.update(cx, |this, cx| {
                            this.active_tab = QuickReactTab::Official;
                            this.scroll_handle.set_offset(point(px(0.0), px(0.0)));
                            cx.notify();
                        });
                    })
                    .child(format!(
                        "{} ({})",
                        t(lang, "Chính thức", "Official"),
                        OFFICIAL_REACTION_CATALOG.len()
                    )),
            )
            .child(
                div()
                    .id("qr-tab-all")
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .bg(if all_on {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if all_on { pal.accent } else { pal.border })
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if all_on { pal.accent_fg } else { pal.text2 })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_all.update(cx, |this, cx| {
                            this.active_tab = QuickReactTab::AllEmojis;
                            this.scroll_handle.set_offset(point(px(0.0), px(0.0)));
                            cx.notify();
                        });
                    })
                    .child(t(lang, "Tất cả Emoji", "All Emojis")),
            );
    }

    let mut right_btns = div().flex().items_center().gap(px(4.0));
    if let Some(ref exp) = expanded {
        let view_cust = exp.view.clone();
        right_btns = right_btns.child(
            div()
                .id("qr-customize-toggle")
                .px(px(7.0))
                .py(px(4.0))
                .rounded(px(8.0))
                .bg(if customize_bar {
                    pal.accent_soft
                } else {
                    pal.surface2
                })
                .border_1()
                .border_color(if customize_bar {
                    pal.accent
                } else {
                    pal.border
                })
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if customize_bar {
                    pal.accent_fg
                } else {
                    pal.text2
                })
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view_cust.update(cx, |this, cx| {
                        this.customize_bar = !this.customize_bar;
                        cx.notify();
                    });
                })
                .child(t(lang, "Tuỳ chỉnh", "Customize")),
        );
    }
    if customize_bar {
        right_btns = right_btns.child(
            div()
                .id("qr-reset-btn")
                .px(px(7.0))
                .py(px(4.0))
                .rounded(px(8.0))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .text_size(pal.fs(11.0))
                .text_color(pal.text2)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::reaction::reset_personal_quick_react(cx);
                })
                .child(t(lang, "Mặc định", "Default")),
        );
    }
    controls_row = controls_row.child(tabs_row).child(right_btns);
    card = card.child(controls_row);

    if customize_bar {
        card = card.child(
            div()
                .text_size(pal.fs(11.0))
                .text_color(pal.muted)
                .child(format!(
                    "{} ({}/8) — {}",
                    t(lang, "Thanh cảm xúc", "Reaction bar"),
                    personal_bar.len(),
                    t(
                        lang,
                        "Nhấn để thêm/bớt, kéo thả ở trên để sắp xếp",
                        "Click to add/remove, drag top bar to reorder"
                    )
                )),
        );
    }

    let fallback_items;
    let items: &[CatalogGridItem] = if let Some(ref exp) = expanded {
        exp.cached_items
    } else {
        let picker = reg.picker.read(cx);
        fallback_items = build_catalog_items(
            active_tab,
            "",
            lang,
            &picker.emoji_entries,
            &picker.reaction_sprite_positions,
        );
        &fallback_items
    };

    let grid_el = render_emoji_grid_scroll(
        EmojiGridProps {
            target,
            lang,
            pal,
            customize_bar,
            personal_bar,
            items,
            scroll_handle: expanded.as_ref().map(|e| e.scroll_handle),
        },
        cx,
    );
    card.child(grid_el)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_bar_expanded_h_accounts_for_all_rows() {
        let h8 = quick_bar_expanded_h(8);
        let h1 = quick_bar_expanded_h(1);
        assert!(h8 > 320.0);
        assert!(h8 > h1);
    }
}
