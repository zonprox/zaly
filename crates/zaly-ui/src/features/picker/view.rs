//! Unified Sticker · Emoji · GIF picker floating view (`PickerView`).

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, Focusable as _, MouseButton, Render, ScrollHandle, Subscription,
    Window, div, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, MainTab, PickerTarget, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::clear_gif_hover_frames;
use crate::design::primitives::segmented::{SegmentItem, segmented_control};
use crate::design::theme::{Palette, palette_from_app};
use crate::design::tokens::{Elevation, Radius};

use super::gif_tab::GifTabState;
use super::helpers::{
    PICKER_H_BIG, PICKER_H_NORMAL, PICKER_W_BIG, PICKER_W_NORMAL, SEARCH_DEBOUNCE_MS,
    STORE_PAGE_STEP, stub_text,
};
use super::sticker_tab::{
    BottomBarState, PackDetailHeaderProps, StickerMainProps, StickerSearchProps,
};
use super::store::StoreBodyProps;

/// Standalone GPUI view for the Sticker / Emoji / GIF picker floating above the composer.
pub struct PickerView {
    target: PickerTarget,
    search_input: Entity<InputState>,
    pub(super) body_scroll: ScrollHandle,
    pub(super) bar_scroll: ScrollHandle,
    pub(super) emoji_group_filter: Option<usize>,
    pub(super) store_limit: usize,
    pub(super) hovered_gif: Option<(String, Instant, u64)>,
    last_placeholder_key: (usize, bool, bool),
    last_synced_kw: String,
    last_outside_dismiss: Option<(usize, Instant)>,
    _subs: Vec<Subscription>,
}

impl PickerView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_for_target(PickerTarget::MainComposer, window, cx)
    }

    pub fn new_for_target(
        target: PickerTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let reg = AppRegistry::cloned(cx);
        let (init_tab, init_store_view, init_lang, init_kw) = {
            let p = reg.picker.read(cx);
            (
                p.pick_tab,
                p.pick_store_view,
                reg.lang(cx),
                p.sticker_kw.clone(),
            )
        };
        let init_ph = Self::search_placeholder(init_tab, init_store_view, init_lang);
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(init_ph));
        if !init_kw.is_empty() {
            search_input.update(cx, |inp, cx| inp.set_value(init_kw.clone(), window, cx));
        }

        let mut subs = Vec::new();
        subs.push(cx.observe(&reg.picker, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.settings, |_, _, cx| {
            if AppRegistry::get(cx).picker.read(cx).sticker_open {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.conversation, |_, _, cx| {
            if AppRegistry::get(cx).picker.read(cx).sticker_open {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.info, |_, _, cx| {
            if AppRegistry::get(cx).picker.read(cx).sticker_open {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.overlay, |_, _, cx| {
            if AppRegistry::get(cx).picker.read(cx).sticker_open {
                cx.notify();
            }
        }));

        subs.push(cx.subscribe_in(
            &search_input,
            window,
            move |this, input, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    let kw = input.read(cx).value().to_string();
                    this.last_synced_kw = kw.clone();
                    let reg = AppRegistry::cloned(cx);
                    let tab = reg.picker.read(cx).pick_tab;

                    if tab == 0 {
                        this.store_limit = STORE_PAGE_STEP;
                        let generation = reg.picker.update(cx, |p, cx| {
                            p.sticker_kw = kw.clone();
                            p.sticker_search_gen = p.sticker_search_gen.wrapping_add(1);
                            if kw.trim().is_empty() {
                                p.sticker_hits.clear();
                                p.sticker_searching = false;
                                p.sticker_search_err.clear();
                            }
                            cx.notify();
                            p.sticker_search_gen
                        });
                        let in_store = reg.picker.read(cx).pick_store_view;
                        if !kw.trim().is_empty() && !in_store {
                            let q = kw;
                            let reg_s = reg.clone();
                            cx.spawn(async move |_this, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(SEARCH_DEBOUNCE_MS))
                                    .await;
                                let still_latest = reg_s
                                    .picker
                                    .read_with(cx, |p, _| p.sticker_search_gen == generation);
                                if still_latest {
                                    cx.update(|cx| {
                                        actions::picker::run_sticker_search(q, cx);
                                    });
                                }
                            })
                            .detach();
                        }
                    } else if tab == 2 {
                        let generation = reg.picker.update(cx, |p, cx| {
                            p.sticker_kw = kw.clone();
                            p.gif_search_gen = p.gif_search_gen.wrapping_add(1);
                            cx.notify();
                            p.gif_search_gen
                        });
                        let q = kw;
                        let reg_g = reg.clone();
                        cx.spawn(async move |_this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(SEARCH_DEBOUNCE_MS))
                                .await;
                            let still_latest = reg_g
                                .picker
                                .read_with(cx, |p, _| p.gif_search_gen == generation);
                            if still_latest {
                                cx.update(|cx| {
                                    actions::picker::load_gifs(q, cx);
                                });
                            }
                        })
                        .detach();
                    } else {
                        reg.picker.update(cx, |p, cx| {
                            p.sticker_kw = kw;
                            cx.notify();
                        });
                    }
                }
                InputEvent::PressEnter { .. } => {
                    let kw = input.read(cx).value().trim().to_string();
                    let tab = AppRegistry::get(cx).picker.read(cx).pick_tab;
                    if tab == 0 && !kw.is_empty() {
                        actions::picker::run_sticker_search(kw, cx);
                    } else if tab == 2 {
                        actions::picker::load_gifs(kw, cx);
                    }
                }
                _ => {}
            },
        ));

        Self {
            target,
            search_input,
            body_scroll: ScrollHandle::new(),
            bar_scroll: ScrollHandle::new(),
            emoji_group_filter: None,
            store_limit: STORE_PAGE_STEP,
            hovered_gif: None,
            last_placeholder_key: (init_tab, init_store_view, init_lang.is_en()),
            last_synced_kw: init_kw,
            last_outside_dismiss: None,
            _subs: subs,
        }
    }

    pub fn was_just_dismissed_for_tab(&self, tab: usize) -> bool {
        self.last_outside_dismiss
            .is_some_and(|(t_prev, at)| t_prev == tab && at.elapsed() < Duration::from_millis(250))
    }

    fn search_placeholder(tab: usize, store_view: bool, lang: Lang) -> &'static str {
        if tab == 1 {
            t(lang, "Tìm kiếm emoji", "Search emoji")
        } else if tab == 2 {
            t(lang, "Tìm kiếm GIF thịnh hành…", "Search trending GIFs…")
        } else if store_view {
            t(lang, "Tìm bộ sticker", "Search sticker packs")
        } else {
            t(lang, "Tìm kiếm sticker", "Search stickers")
        }
    }

    fn sync_input_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reg = AppRegistry::get(cx);
        let (tab, store_view, lang, store_kw) = {
            let p = reg.picker.read(cx);
            (
                p.pick_tab,
                p.pick_store_view,
                reg.lang(cx),
                p.sticker_kw.clone(),
            )
        };
        let key = (tab, store_view, lang.is_en());
        if self.last_placeholder_key != key {
            self.last_placeholder_key = key;
            let ph = Self::search_placeholder(tab, store_view, lang);
            self.search_input
                .update(cx, |inp, cx| inp.set_placeholder(ph, window, cx));
        }
        if self.last_synced_kw != store_kw {
            self.last_synced_kw = store_kw.clone();
            self.search_input
                .update(cx, |inp, cx| inp.set_value(store_kw, window, cx));
        }
    }

    fn render_header(
        &self,
        tab: usize,
        big: bool,
        can_expand: bool,
        lang: Lang,
        pal: Palette,
    ) -> AnyElement {
        let make_seg = |id: &'static str,
                        kind: IconKind,
                        label: &'static str,
                        target_tab: usize|
         -> SegmentItem {
            SegmentItem {
                id: gpui::ElementId::Name(id.into()),
                label: label.into(),
                icon: Some(kind),
                badge: None,
                active: tab == target_tab,
                on_select: Box::new(move |_, cx| {
                    AppRegistry::cloned(cx).picker.update(cx, |p, cx| {
                        p.pick_tab = target_tab;
                        p.sticker_kw.clear();
                        p.sticker_hits.clear();
                        p.sticker_searching = false;
                        cx.notify();
                    });
                    if target_tab == 0 {
                        actions::picker::open_stickers(cx);
                    } else if target_tab == 1 {
                        actions::picker::load_emoji(cx);
                    } else {
                        actions::picker::load_gifs(String::new(), cx);
                    }
                }),
            }
        };

        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .border_b_1()
            .border_color(pal.line_soft)
            .flex_shrink_0()
            .child(segmented_control(
                vec![
                    make_seg("pick-tab-stk", IconKind::Sticker, "Sticker", 0),
                    make_seg("pick-tab-emo", IconKind::Smile, "Emoji", 1),
                    make_seg("pick-tab-gif", IconKind::Image, "GIF", 2),
                ],
                true,
                false,
                pal,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .when(can_expand, |el| {
                        el.child(
                            div()
                                .id("pick-toggle-big")
                                .size(px(28.0))
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(if big {
                                        t(lang, "Thu gọn khung chọn", "Compact picker")
                                    } else {
                                        t(lang, "Mở rộng khung chọn", "Expand picker")
                                    })
                                    .build(window, cx)
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    AppRegistry::cloned(cx).picker.update(cx, |p, cx| {
                                        p.pick_big = !p.pick_big;
                                        cx.notify();
                                    });
                                })
                                .child(icon(
                                    if big {
                                        IconKind::Minimize
                                    } else {
                                        IconKind::Maximize
                                    },
                                    15.0,
                                    pal.muted,
                                )),
                        )
                    })
                    .child(
                        div()
                            .id("pick-close")
                            .size(px(28.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .tooltip(move |window, cx| {
                                Tooltip::new(t(lang, "Đóng", "Close")).build(window, cx)
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                AppRegistry::cloned(cx).picker.update(cx, |p, cx| {
                                    p.sticker_open = false;
                                    cx.notify();
                                });
                            })
                            .child(icon(IconKind::Close, 15.0, pal.muted)),
                    ),
            )
            .into_any_element()
    }

    fn render_search_bar(&self, pal: Palette, cx: &mut Context<Self>) -> AnyElement {
        div()
            .px(px(10.0))
            .pt(px(6.0))
            .pb(px(5.0))
            .flex_shrink_0()
            .child(
                div()
                    .id("picker-search-box")
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .cursor_text()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            let fh = this.search_input.focus_handle(cx);
                            window.focus(&fh, cx);
                        }),
                    )
                    .child(icon(IconKind::Search, 13.5, pal.muted))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search_input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .bg(gpui::transparent_black())
                                .px(px(0.0))
                                .small()
                                .cleanable(true),
                        ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for PickerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let open = {
            let p = reg.picker.read(cx);
            p.sticker_open && p.target == self.target
        };
        if !open {
            if self.hovered_gif.take().is_some() {
                clear_gif_hover_frames(cx);
            }
            return div().into_any_element();
        }

        self.sync_input_state(window, cx);
        let reg = AppRegistry::cloned(cx);

        let (
            lang,
            tab,
            big,
            store_view,
            store_tab,
            pack_view,
            kw,
            hits,
            mine,
            saved,
            owned,
            store_packs,
            pack_hits,
            pack_loading,
            recent,
            store_loading,
            searching,
            search_err,
            emoji_entries,
            gif_items,
            gif_loading,
            gif_err,
            show_info,
            rail_tab,
            has_active,
        ) = {
            let p = reg.picker.read(cx);
            let info = reg.info.read(cx);
            let ov = reg.overlay.read(cx);
            let conv = reg.conversation.read(cx);
            (
                reg.lang(cx),
                p.pick_tab,
                p.pick_big,
                p.pick_store_view,
                p.pick_store_tab,
                p.pick_pack_view,
                p.sticker_kw.clone(),
                p.sticker_hits.clone(),
                reg.downloaded_sticker_packs(cx),
                p.saved_packs.clone(),
                p.owned_packs.clone(),
                p.sticker_store_packs.clone(),
                p.sticker_pack_hits.clone(),
                p.sticker_pack_loading.clone(),
                p.sticker_recent.clone(),
                p.sticker_loading,
                p.sticker_searching,
                p.sticker_search_err.clone(),
                p.emoji_entries.clone(),
                p.gif_items.clone(),
                p.gif_loading,
                p.gif_err.clone(),
                info.show_info,
                ov.rail_tab,
                conv.active.is_some(),
            )
        };

        let pal = palette_from_app(cx);
        let query = if tab == 0 || tab == 2 {
            kw.trim().to_string()
        } else {
            String::new()
        };
        let main_packs: Vec<domain::StickerPack> = mine
            .iter()
            .take(actions::picker::MAIN_PACK_LIMIT)
            .cloned()
            .collect();
        let show_bar = tab == 0 && (!store_view || store_tab == 1 || pack_view.is_some());
        let search_active = tab == 0 && !store_view && pack_view.is_none() && !query.is_empty();

        let vp = window.viewport_size();
        let vw = f32::from(vp.width);
        let vh = f32::from(vp.height);
        let side_w = if vw > 100.0 && vw < 900.0 {
            0.0
        } else if vw > 100.0 && vw < 1060.0 {
            286.0
        } else {
            320.0
        };
        let info_w = if show_info && rail_tab != MainTab::Contacts && has_active && vw >= 1160.0 {
            300.0
        } else {
            0.0
        };
        let avail_w = if vw > 100.0 {
            if self.target == PickerTarget::MediaViewer {
                (vw - 32.0).max(280.0)
            } else {
                (vw - 64.0 - side_w - info_w - 24.0).max(280.0)
            }
        } else {
            PICKER_W_BIG
        };
        let avail_h = if vh > 100.0 {
            if self.target == PickerTarget::MediaViewer {
                (vh - 140.0).max(240.0)
            } else {
                (vh - 190.0).max(260.0)
            }
        } else {
            PICKER_H_BIG
        };
        let can_expand = avail_w >= PICKER_W_NORMAL + 64.0 && avail_h >= PICKER_H_NORMAL + 40.0;
        let effective_big = big && can_expand;
        let (w, h) = if effective_big {
            (PICKER_W_BIG.min(avail_w), PICKER_H_BIG.min(avail_h))
        } else {
            (PICKER_W_NORMAL.min(avail_w), PICKER_H_NORMAL.min(avail_h))
        };

        let body_content: AnyElement = if tab == 1 {
            self.render_emoji_tab(&emoji_entries, &query, effective_big, lang, pal, cx)
        } else if tab == 2 {
            self.render_gif_tab(
                GifTabState {
                    items: &gif_items,
                    loading: gif_loading,
                    err: &gif_err,
                    kw: &kw,
                },
                effective_big,
                lang,
                pal,
                cx,
            )
        } else if let Some(pv) = pack_view {
            let items = pack_hits.get(&pv).cloned().unwrap_or_default();
            let loading = pack_loading.contains(&pv);
            if loading && items.is_empty() {
                stub_text(t(lang, "Đang tải bộ…", "Loading pack…"), pal)
            } else if items.is_empty() {
                stub_text(
                    t(lang, "Không tải được bộ này.", "Failed to load this pack."),
                    pal,
                )
            } else {
                self.render_sticker_grid("pv", &items, effective_big, pal, cx)
            }
        } else if store_view {
            self.render_store_body(
                StoreBodyProps {
                    store_tab,
                    query: &query,
                    mine: &mine,
                    saved: &saved,
                    owned: &owned,
                    store_packs: &store_packs,
                    pack_hits: &pack_hits,
                    store_loading,
                    lang,
                    pal,
                },
                cx,
            )
        } else if search_active {
            self.render_sticker_search(
                StickerSearchProps {
                    query: &query,
                    hits: &hits,
                    mine: &mine,
                    store_packs: &store_packs,
                    searching,
                    err: &search_err,
                    big: effective_big,
                    lang,
                    pal,
                },
                cx,
            )
        } else {
            self.render_sticker_main(
                StickerMainProps {
                    packs: &main_packs,
                    recent: &recent,
                    pack_hits: &pack_hits,
                    pack_loading: &pack_loading,
                    catalog_loading: store_loading,
                    big: effective_big,
                    lang,
                    pal,
                },
                cx,
            )
        };

        let mut panel = div()
            .id("picker-popover")
            .occlude()
            .w(px(w))
            .h(px(h))
            .rounded(px(Radius::PANEL))
            .bg(pal.popover_bg)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(Elevation::popover(pal.is_dark))
            .flex()
            .flex_col()
            .overflow_hidden()
            .text_color(pal.text)
            .on_scroll(|_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                let p_ent = AppRegistry::get(cx).picker.clone();
                let prev_tab = p_ent.read(cx).pick_tab;
                this.last_outside_dismiss = Some((prev_tab, Instant::now()));
                p_ent.update(cx, |p, cx| {
                    if p.sticker_open {
                        p.sticker_open = false;
                        cx.notify();
                    }
                });
            }))
            .child(self.render_header(tab, effective_big, can_expand, lang, pal));

        if (tab == 0 && pack_view.is_none()) || tab == 2 {
            panel = panel.child(self.render_search_bar(pal, cx));
        }

        if tab == 0 {
            if let Some(pv) = pack_view {
                panel = panel.child(self.render_pack_detail_header(PackDetailHeaderProps {
                    pv,
                    mine: &mine,
                    saved: &saved,
                    owned: &owned,
                    store_packs: &store_packs,
                    pack_hits: &pack_hits,
                    lang,
                    pal,
                }));
            } else if store_view {
                panel = panel.child(self.render_store_header(store_tab, lang, pal));
            }
        }

        panel = panel.child(
            div()
                .id("picker-body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.body_scroll)
                .p(px(10.0))
                .child(body_content),
        );

        if show_bar {
            panel = panel.child(self.render_bottom_bar(
                &mine,
                &pack_hits,
                BottomBarState {
                    pack_view,
                    store_view,
                    store_tab,
                },
                pal,
                cx,
            ));
        }

        panel.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::helpers::THUMB_W;
    use super::*;

    #[test]
    fn picker_dimensions_expand_when_big() {
        const _: () = assert!(PICKER_W_BIG > PICKER_W_NORMAL);
        const _: () = assert!(PICKER_H_BIG > PICKER_H_NORMAL);
        assert_eq!(THUMB_W, 130);
    }
}
