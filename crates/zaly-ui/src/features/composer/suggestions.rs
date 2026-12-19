//! Composer inline suggestion overlays (mentions, `:shortcode` bar, sticker suggest)
//! and unified bottom action bar.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::FontWeight;
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, Context, ImageSource, MouseButton,
    ObjectFit, SharedString, Window, div, ease_out_quint, img, point, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_content::text::fold_vi_ascii;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{
    PickerStickerProps, render_picker_sticker_img_with_hint, request_emoji,
};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::popover::{MenuItemOpts, menu_item, popover_surface};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_content_area, mask_text_dots};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::autocomplete::trailing_mention_query;
use super::formatting::sync_editor_decorations;
use super::view::ComposerView;

type ClickHandler = Box<dyn Fn(&mut Window, &mut App)>;

pub(super) struct ActionRowProps {
    pub(super) picker_open: bool,
    pub(super) pick_tab: usize,
    pub(super) fmt_open: bool,
    pub(super) textarea_wrap: AnyElement,
    pub(super) right_btn: AnyElement,
    pub(super) lang: Lang,
    pub(super) pal: Palette,
}

impl ComposerView {
    pub(super) fn resolve_mention_candidates(
        &self,
        is_group: bool,
        draft: &str,
        group_members: &[domain::GroupMember],
        aliases: &HashMap<String, String>,
    ) -> Option<(usize, Vec<domain::GroupMember>)> {
        if !is_group {
            return None;
        }
        let (at, q) = trailing_mention_query(draft)?;
        if self.mention_dismissed_at == Some(at) {
            return None;
        }
        let ql = q.to_lowercase();
        let qf = fold_vi_ascii(&ql);
        let mut list: Vec<domain::GroupMember> = Vec::with_capacity(7);
        let all_match = qf.is_empty()
            || "all".starts_with(&qf)
            || "tat ca".starts_with(&qf)
            || "moi nguoi".starts_with(&qf)
            || "everyone".starts_with(&qf);
        if all_match {
            list.push(domain::GroupMember {
                uid: "-1".into(),
                name: "All".into(),
                ..Default::default()
            });
        }
        for m in group_members {
            if list.len() >= 7 {
                break;
            }
            let alias = aliases
                .get(&m.uid)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty());
            let display = alias.unwrap_or(m.name.as_str());
            if display.is_empty() {
                continue;
            }
            let matches = ql.is_empty()
                || display.to_lowercase().contains(&ql)
                || fold_vi_ascii(display).contains(&qf)
                || m.name.to_lowercase().contains(&ql)
                || fold_vi_ascii(&m.name).contains(&qf);
            if matches {
                let mut item = m.clone();
                if let Some(a) = alias {
                    item.name = a.to_string();
                }
                list.push(item);
            }
        }
        (!list.is_empty()).then_some((at, list))
    }

    pub(super) fn render_mention_popup(
        &self,
        draft: &str,
        at_pos: usize,
        members: &[domain::GroupMember],
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = if at_pos <= draft.len() && draft.is_char_boundary(at_pos) {
            draft[..at_pos].to_string()
        } else {
            draft.to_string()
        };
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(10.0))
            .bg(pal.glass)
            .border_1()
            .border_color(pal.border_strong)
            .child(
                div()
                    .text_size(pal.fs(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.muted)
                    .pb(px(3.0))
                    .child(t(lang, "Nhắc thành viên", "Mention member")),
            );

        let flags = AntiPeekFlags::from_app(cx);
        let selected = self.mention_sel_idx.min(members.len().saturating_sub(1));
        for (idx, m) in members.iter().enumerate() {
            let is_all = m.uid == "-1";
            let is_sel = idx == selected;
            let mname = m.name.clone();
            let next_draft = format!("{base}@{mname} ");
            let leading: AnyElement = if is_all {
                div()
                    .size(px(24.0))
                    .rounded_full()
                    .bg(pal.accent_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(pal.fs(11.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.accent_fg)
                    .child("@")
                    .into_any_element()
            } else {
                render_avatar(&m.avatar, &m.name, 24.0, false, pal, cx)
            };
            let label = if is_all {
                t(lang, "All · Nhắc tất cả", "All · Notify everyone").to_string()
            } else {
                m.name.clone()
            };
            let label_el = div()
                .flex_1()
                .min_w_0()
                .text_size(pal.fs(12.0))
                .font_weight(if is_all || is_sel {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if is_all { pal.accent_fg } else { pal.text })
                .truncate()
                .child(label)
                .into_any_element();
            let masked_label = if is_all {
                label_el
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .child(mask_text_dots(
                        label_el,
                        "••••••",
                        flags.hide_names,
                        "prv-composer",
                        12.5,
                        pal.text,
                    ))
                    .into_any_element()
            };
            let mut row = div()
                .id(SharedString::from(format!("mn-{idx}-{}", m.uid)))
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(8.0))
                .when(is_sel, move |el| el.bg(pal.surface3))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.set_draft_and_focus(next_draft.clone(), window, cx);
                }))
                .child(leading)
                .child(masked_label);

            if m.admin {
                row = row.child(
                    div()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded_full()
                        .bg(pal.accent_soft)
                        .text_color(pal.accent_fg)
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(t(lang, "Trưởng nhóm", "Group owner")),
                );
            }
            list = list.child(row);
        }

        list.into_any_element()
    }

    pub(super) fn render_shortcode_bar(
        &self,
        draft: &str,
        start_idx: usize,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let prefix = if start_idx <= draft.len() && draft.is_char_boundary(start_idx) {
            draft[..start_idx].to_string()
        } else {
            String::new()
        };

        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(10.0))
            .bg(pal.panel2)
            .border_1()
            .border_color(pal.border);

        for (idx, item) in self.emoji_suggestions.iter().enumerate() {
            let next_draft = format!("{prefix}{} ", item.insert);
            let glyph: AnyElement = if !item.sprite_pos.is_empty() {
                if let Some(cell) = request_emoji(&item.sprite_pos, cx) {
                    img(ImageSource::Render(cell))
                        .size(px(18.0))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element()
                } else {
                    div()
                        .size(px(16.0))
                        .rounded_full()
                        .bg(pal.neutral_tint(0.10, 0.12))
                        .into_any_element()
                }
            } else {
                div()
                    .text_size(pal.fs(15.0))
                    .child(item.insert.clone())
                    .into_any_element()
            };

            row = row.child(
                div()
                    .id(SharedString::from(format!("sc-emo-{idx}")))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(8.0))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent_soft).border_color(pal.accent))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.set_draft_and_focus(next_draft.clone(), window, cx);
                    }))
                    .child(glyph)
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.text2)
                            .child(item.code.clone()),
                    ),
            );
        }

        let flags = AntiPeekFlags::from_app(cx);
        mask_content_area(
            row.into_any_element(),
            flags.hide_chat,
            "prv-composer",
            0.06,
            None,
        )
    }

    pub(super) fn render_sticker_suggest_bar(
        &self,
        beside_emoji_picker: bool,
        lang: Lang,
        pal: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let vw = f32::from(window.viewport_size().width);
        let max_stickers = if beside_emoji_picker {
            if vw > 100.0 && vw < 760.0 { 4 } else { 5 }
        } else if vw > 100.0 && vw < 580.0 {
            4
        } else if vw > 100.0 && vw < 820.0 {
            5
        } else {
            6
        };

        let mut card = div()
            .id("composer-sticker-suggest-card")
            .flex()
            .items_center()
            .gap(px(4.0))
            .pl(px(10.0))
            .pr(px(7.0))
            .py(px(5.0))
            .rounded(px(14.0))
            .bg(pal.glass)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(vec![BoxShadow {
                color: pal.black_alpha(if pal.is_dark { 0.44 } else { 0.14 }),
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(22.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .child(
                div()
                    .pr(px(4.0))
                    .text_size(pal.fs(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.muted)
                    .flex_shrink_0()
                    .child(t(lang, "Gợi ý", "Suggest")),
            );

        for (idx, st) in self
            .suggested_stickers
            .iter()
            .take(max_stickers)
            .enumerate()
        {
            let sid = st.id;
            let hit = st.clone();
            let url = st.thumb_src(130);
            let hint = st.fetch_hint();
            let inst_key = format!("ss-{}-{idx}-{sid}", self.suggest_gen);
            card = card.child(
                div()
                    .id(SharedString::from(inst_key.clone()))
                    .size(px(46.0))
                    .rounded(px(10.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.set_draft_and_focus(String::new(), window, cx);
                        this.suggested_stickers.clear();
                        this.suggest_kw_last = None;
                        actions::picker::send_sticker_now(hit.clone(), cx);
                    }))
                    .child(render_picker_sticker_img_with_hint(
                        PickerStickerProps {
                            instance_key: &inst_key,
                            sticker_id: sid,
                            static_src: &url,
                            hint,
                            size_px: 42.0,
                            pal,
                        },
                        cx,
                    )),
            );
        }

        card = card.child(
            div()
                .id("composer-sticker-suggest-close")
                .ml(px(2.0))
                .size(px(22.0))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .tooltip(move |window, cx| {
                    Tooltip::new(t(lang, "Ẩn gợi ý", "Dismiss")).build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.suggest_dismissed_kw = this.suggest_kw_last.clone();
                    cx.notify();
                }))
                .child(icon(IconKind::Close, 11.5, pal.muted)),
        );

        let flags = AntiPeekFlags::from_app(cx);
        let animated_card: AnyElement = if pal.reduce_motion {
            card.into_any_element()
        } else {
            card.with_animation(
                ("composer-sticker-suggest-in", self.suggest_gen),
                Animation::new(Duration::from_millis(170)).with_easing(ease_out_quint()),
                |el, delta| el.opacity(0.15 + 0.85 * delta).mb(px(-(1.0 - delta) * 8.0)),
            )
            .into_any_element()
        };
        let masked_card = mask_content_area(
            animated_card,
            flags.hide_chat,
            "prv-composer-suggest",
            0.06,
            None,
        );

        let mut overlay = div()
            .id("composer-sticker-suggest-overlay")
            .group("prv-composer-suggest")
            .hover(|s| s)
            .absolute()
            .bottom_full()
            .pb(px(6.0))
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(masked_card);
        if beside_emoji_picker {
            overlay = overlay.right(px(16.0));
        } else {
            overlay = overlay.left(px(16.0));
        }
        gpui::deferred(overlay).with_priority(22).into_any_element()
    }

    pub(super) fn render_action_row(
        &self,
        props: ActionRowProps,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = props.pal;
        let lang = props.lang;
        let picker_open = props.picker_open;
        let pick_tab = props.pick_tab;
        let fmt_open = props.fmt_open;

        let tool_btn = |id: &'static str,
                        tooltip: &'static str,
                        kind: IconKind,
                        active: bool,
                        on_click: ClickHandler|
         -> AnyElement {
            let bg = if active {
                pal.accent_soft
            } else {
                gpui::transparent_black()
            };
            let fg = if active { pal.accent_fg } else { pal.muted };
            div()
                .id(id)
                .size(px(30.0))
                .rounded(px(8.0))
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(if active {
                        pal.accent_soft
                    } else {
                        pal.hover_subtle
                    })
                })
                .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(window, cx);
                })
                .child(icon(kind, 17.0, fg))
                .into_any_element()
        };

        let tools_left = div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .flex_shrink_0()
            .pb(px(1.0))
            .child(
                div()
                    .id("tool-picker")
                    .size(px(30.0))
                    .rounded(px(8.0))
                    .bg(if picker_open {
                        pal.accent_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .when(picker_open, |el| {
                        el.border_1().border_color(pal.accent_border())
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(if picker_open {
                            pal.accent_soft
                        } else {
                            pal.hover_subtle
                        })
                    })
                    .tooltip(move |window, cx| {
                        Tooltip::new(t(lang, "Emoji, Sticker & GIF", "Emoji, Stickers & GIFs"))
                            .build(window, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, _cx| {
                            this.dismissed_picker_tab = if picker_open {
                                Some((pick_tab, Instant::now()))
                            } else {
                                None
                            };
                        }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if this
                            .dismissed_picker_tab
                            .take()
                            .is_some_and(|(_, at)| at.elapsed() < Duration::from_millis(400))
                        {
                            AppRegistry::cloned(cx).picker.update(cx, |p, cx| {
                                if p.sticker_open {
                                    p.sticker_open = false;
                                    cx.notify();
                                }
                            });
                        } else {
                            let cur_tab = AppRegistry::get(cx).picker.read(cx).pick_tab;
                            actions::picker::open_picker(cur_tab, cx);
                        }
                    }))
                    .child(icon(
                        IconKind::Smile,
                        17.0,
                        if picker_open {
                            pal.accent_fg
                        } else {
                            pal.muted
                        },
                    )),
            )
            .child(tool_btn(
                "tool-image",
                t(lang, "Gửi hình ảnh", "Send images"),
                IconKind::Image,
                false,
                Box::new(move |_, cx| {
                    actions::chat_send::pick_image(cx);
                }),
            ))
            .child({
                let attach_open = self.attach_menu_open;
                let view_attach = cx.entity().clone();
                let mut wrap = div().relative().child(
                    div()
                        .id("tool-file")
                        .size(px(30.0))
                        .rounded(px(Radius::SM))
                        .bg(if attach_open {
                            pal.accent_soft
                        } else {
                            gpui::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(if attach_open {
                                pal.accent_hover()
                            } else {
                                pal.hover_subtle
                            })
                        })
                        .active(move |s| s.bg(pal.active_subtle))
                        .tooltip(move |window, cx| {
                            Tooltip::new(t(
                                lang,
                                "Đính kèm tệp hoặc thư mục",
                                "Attach files or folder",
                            ))
                            .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.screenshot_menu_open = false;
                            this.attach_menu_open = !this.attach_menu_open;
                            cx.notify();
                        }))
                        .child(icon(
                            IconKind::Paperclip,
                            17.0,
                            if attach_open {
                                pal.accent_fg
                            } else {
                                pal.muted
                            },
                        )),
                );
                if attach_open {
                    let v1 = view_attach.clone();
                    let v2 = view_attach.clone();
                    let v3 = view_attach;
                    let menu = popover_surface(198.0, pal)
                        .child(menu_item(
                            "attach-menu-files",
                            t(lang, "Gửi tệp…", "Send files…"),
                            MenuItemOpts {
                                icon: Some(IconKind::File),
                                ..Default::default()
                            },
                            pal,
                            move |_, cx| {
                                v1.update(cx, |this, cx| {
                                    this.attach_menu_open = false;
                                    cx.notify();
                                });
                                actions::chat_send::pick_file(cx);
                            },
                        ))
                        .child(menu_item(
                            "attach-menu-folder",
                            t(lang, "Gửi thư mục…", "Send folder…"),
                            MenuItemOpts {
                                icon: Some(IconKind::FolderPlus),
                                ..Default::default()
                            },
                            pal,
                            move |_, cx| {
                                v2.update(cx, |this, cx| {
                                    this.attach_menu_open = false;
                                    cx.notify();
                                });
                                actions::chat_send::pick_folder(cx);
                            },
                        ))
                        .child(menu_item(
                            "attach-menu-contact",
                            t(lang, "Gửi danh thiếp…", "Send business card…"),
                            MenuItemOpts {
                                icon: Some(IconKind::Contacts),
                                ..Default::default()
                            },
                            pal,
                            move |window, cx| {
                                v3.update(cx, |this, cx| {
                                    this.open_contact_card_modal(window, cx);
                                });
                            },
                        ));
                    wrap = wrap.child(
                        gpui::deferred(
                            div()
                                .absolute()
                                .bottom(px(36.0))
                                .left(px(0.0))
                                .occlude()
                                .child(menu),
                        )
                        .with_priority(50),
                    );
                }
                wrap
            })
            .child({
                let shot_open = self.screenshot_menu_open;
                let view_shot = cx.entity().clone();
                let (hk_inc, hk_hide) = {
                    let ss = &AppRegistry::get(cx).settings.read(cx).shell_settings;
                    (
                        ss.screenshot_hotkey.clone(),
                        ss.screenshot_hide_hotkey.clone(),
                    )
                };
                let mut wrap = div().relative().child(
                    div()
                        .id("tool-screenshot")
                        .size(px(30.0))
                        .rounded(px(Radius::SM))
                        .bg(if shot_open {
                            pal.accent_soft
                        } else {
                            gpui::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(if shot_open {
                                pal.accent_hover()
                            } else {
                                pal.hover_subtle
                            })
                        })
                        .active(move |s| s.bg(pal.active_subtle))
                        .tooltip(move |window, cx| {
                            Tooltip::new(t(
                                lang,
                                "Chụp màn hình & chú thích",
                                "Capture & annotate screenshot",
                            ))
                            .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.attach_menu_open = false;
                            this.screenshot_menu_open = !this.screenshot_menu_open;
                            cx.notify();
                        }))
                        .child(icon(
                            IconKind::Camera,
                            17.0,
                            if shot_open { pal.accent_fg } else { pal.muted },
                        )),
                );
                if shot_open {
                    let v1 = view_shot.clone();
                    let v2 = view_shot;
                    let inc_lbl = if hk_inc.is_empty() {
                        t(lang, "Chụp kèm Zaly", "Capture with Zaly").to_string()
                    } else {
                        format!(
                            "{} ({hk_inc})",
                            t(lang, "Chụp kèm Zaly", "Capture with Zaly")
                        )
                    };
                    let hide_lbl = if hk_hide.is_empty() {
                        t(lang, "Ẩn Zaly rồi chụp", "Hide Zaly & capture").to_string()
                    } else {
                        format!(
                            "{} ({hk_hide})",
                            t(lang, "Ẩn Zaly rồi chụp", "Hide Zaly & capture")
                        )
                    };
                    let menu = popover_surface(254.0, pal)
                        .child(menu_item(
                            "shot-menu-include",
                            inc_lbl,
                            MenuItemOpts {
                                icon: Some(IconKind::Monitor),
                                ..Default::default()
                            },
                            pal,
                            move |_, cx| {
                                v1.update(cx, |this, cx| {
                                    this.screenshot_menu_open = false;
                                    cx.notify();
                                });
                                actions::screenshot::request_screenshot(
                                    domain::CaptureMode::IncludeWindow,
                                    cx,
                                );
                            },
                        ))
                        .child(menu_item(
                            "shot-menu-hide",
                            hide_lbl,
                            MenuItemOpts {
                                icon: Some(IconKind::EyeOff),
                                ..Default::default()
                            },
                            pal,
                            move |_, cx| {
                                v2.update(cx, |this, cx| {
                                    this.screenshot_menu_open = false;
                                    cx.notify();
                                });
                                actions::screenshot::request_screenshot(
                                    domain::CaptureMode::HideWindow,
                                    cx,
                                );
                            },
                        ));
                    wrap = wrap.child(
                        gpui::deferred(
                            div()
                                .absolute()
                                .bottom(px(36.0))
                                .left(px(0.0))
                                .occlude()
                                .child(menu),
                        )
                        .with_priority(50),
                    );
                }
                wrap
            })
            .child(
                div()
                    .id("tool-fmt-aa")
                    .h(px(30.0))
                    .px(px(7.0))
                    .rounded(px(Radius::SM))
                    .bg(if fmt_open {
                        pal.accent_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .when(fmt_open, |el| {
                        el.border_1().border_color(pal.accent_border())
                    })
                    .text_color(if fmt_open { pal.accent_fg } else { pal.muted })
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| {
                        s.bg(if fmt_open {
                            pal.accent_hover()
                        } else {
                            pal.hover_subtle
                        })
                    })
                    .active(move |s| s.bg(pal.active_subtle))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t(lang, "Định dạng tin nhắn", "Format message"))
                            .build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        let comp = AppRegistry::cloned(cx).composer;
                        let next = !comp.read(cx).composer_fmt_open;
                        if !next {
                            this.show_symbols = false;
                            comp.update(cx, |c, cx| {
                                c.composer_fmt.clear();
                                cx.notify();
                            });
                        }
                        actions::chat_draft::set_composer_fmt_open(next, cx);
                        sync_editor_decorations(&this.draft_input, cx);
                        this.focus_draft(window, cx);
                    }))
                    .child("Aa"),
            );

        div()
            .w_full()
            .flex()
            .items_end()
            .gap(px(6.0))
            .px(px(8.0))
            .py(px(6.0))
            .child(tools_left)
            .child(props.textarea_wrap)
            .child(div().flex_shrink_0().child(props.right_btn))
            .into_any_element()
    }

    pub(super) fn render_send_locked_banner(
        &self,
        wp_active: bool,
        lang: Lang,
        pal: Palette,
    ) -> AnyElement {
        div()
            .id("composer-lock-banner")
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .px(px(14.0))
            .py(px(11.0))
            .rounded(px(Radius::PANEL))
            .bg(if wp_active {
                pal.glass
            } else {
                pal.composer_bg
            })
            .border_1()
            .border_color(pal.border)
            .child(icon(IconKind::Lock, 15.0, pal.muted))
            .child(
                div()
                    .text_size(pal.fs(TypeScale::BODY))
                    .text_color(pal.muted)
                    .child(t(
                        lang,
                        "Chỉ trưởng nhóm và phó nhóm mới có thể gửi tin nhắn",
                        "Only group owner and admins can send messages",
                    )),
            )
            .into_any_element()
    }
}
