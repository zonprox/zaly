//! Sticker pack preview modal (`StickerPackPreviewModal`) and old/pinned message preview (`MsgPreviewModal`).

use std::time::Duration;

use gpui::prelude::*;
use gpui::{AnyElement, App, AsyncApp, FontWeight, SharedString, Window, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, MainTab, MsgPreviewModalState, actions};

use crate::design::format::{fmt_rel_time, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{
    PickerStickerProps, render_picker_sticker_img_with_hint, render_rich_text,
};
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::primitives::privacy::{
    AntiPeekFlags, mask_content_area_full, mask_text_dots, masked_media_placeholder,
};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::close_active_modal;

fn sticker_pack_display_name(
    cat: i64,
    saved: &[domain::StickerPack],
    store_packs: &[domain::StickerPack],
) -> String {
    saved
        .iter()
        .chain(store_packs.iter())
        .find(|p| p.id == cat && !p.name.trim().is_empty())
        .map(|p| p.name.clone())
        .unwrap_or_else(|| format!("Pack {cat}"))
}

pub(super) fn render_sticker_pack_preview_modal(
    cat: i64,
    lang: Lang,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let reg = AppRegistry::cloned(cx);
    let (pack_opt, pack_name, is_saved, is_owned, hits, loading, total) = {
        let pk = reg.picker.read(cx);
        let pack = pk
            .sticker_preview_detail
            .clone()
            .or_else(|| pk.saved_packs.iter().find(|p| p.id == cat).cloned())
            .or_else(|| pk.sticker_store_packs.iter().find(|p| p.id == cat).cloned())
            .or_else(|| pk.sticker_packs.iter().find(|p| p.id == cat).cloned());
        let pack_name = pack
            .as_ref()
            .map(|p| p.name.trim())
            .filter(|x| !x.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                sticker_pack_display_name(cat, &pk.saved_packs, &pk.sticker_store_packs)
            });
        let is_saved = pk.saved_packs.iter().any(|p| p.id == cat);
        let is_owned = is_saved || pk.owned_packs.contains(&cat);
        let hits = pk.sticker_pack_hits.get(&cat).cloned().unwrap_or_default();
        let loading = pk.sticker_pack_loading.contains(&cat);
        let total = pack
            .as_ref()
            .map(|p| p.total)
            .filter(|&n| n > 0)
            .unwrap_or(hits.len() as i64);
        (pack, pack_name, is_saved, is_owned, hits, loading, total)
    };

    let btn_lbl = if is_owned {
        if is_saved {
            t(lang, "Đã tải · Bỏ lưu", "Saved · Remove")
        } else {
            t(lang, "Đã sở hữu · Xoá", "Owned · Remove")
        }
    } else {
        t(lang, "Tải bộ sticker", "Save pack")
    };

    let mut grid = div()
        .id("stk-prev-scroll")
        .max_h(px(340.0))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.0));

    if loading && hits.is_empty() {
        grid = grid.child(
            div()
                .py(px(30.0))
                .text_center()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .child(t(lang, "Đang tải danh sách sticker…", "Loading stickers…")),
        );
    } else if hits.is_empty() {
        grid = grid.child(
            div()
                .py(px(30.0))
                .text_center()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .child(t(
                    lang,
                    "Không tải được preview của bộ sticker này.",
                    "Could not load preview for this sticker pack.",
                )),
        );
    } else {
        for (ri, chunk) in hits.chunks(4).enumerate() {
            let mut row = div().flex().items_center().gap(px(8.0));
            for (ci, h) in chunk.iter().enumerate() {
                let hit = h.clone();
                let sid = h.id;
                let src = h.thumb_src(130);
                let hint = h.fetch_hint();
                let inst_key = format!("prev-{cat}-{sid}-{ri}-{ci}");
                row = row.child(
                    div()
                        .id(SharedString::from(format!("stk-prev-{ri}-{ci}")))
                        .flex_1()
                        .h(px(92.0))
                        .rounded(px(Radius::MD))
                        .bg(pal.surface2)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            let reg = AppRegistry::cloned(cx);
                            reg.picker.update(cx, |pk, _| {
                                pk.sticker_preview_detail = None;
                            });
                            close_active_modal(cx);
                            actions::picker::send_sticker_now(hit.clone(), cx);
                        })
                        .child(render_picker_sticker_img_with_hint(
                            PickerStickerProps {
                                instance_key: &inst_key,
                                sticker_id: sid,
                                static_src: &src,
                                hint,
                                size_px: 76.0,
                                pal,
                            },
                            cx,
                        )),
                );
            }
            grid = grid.child(row);
        }
    }

    let toggle_pack = pack_opt.unwrap_or(domain::StickerPack {
        id: cat,
        name: pack_name.clone(),
        total,
        ..Default::default()
    });

    let close_preview = |cx: &mut App| {
        AppRegistry::cloned(cx).picker.update(cx, |pk, _| {
            pk.sticker_preview_detail = None;
        });
        close_active_modal(cx);
    };

    let card = div()
        .w(px(540.0))
        .rounded(px(Radius::PANEL))
        .bg(pal.sheet_bg())
        .border_1()
        .border_color(pal.border_strong)
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(modal_header(
            t(lang, "Bộ sticker", "Sticker pack"),
            pal,
            move |_, cx| close_preview(cx),
        ))
        .child(
            div()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(pal.fs(14.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(pack_name),
                                )
                                .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
                                    if total > 0 {
                                        format!("{total} {}", t(lang, "sticker", "stickers"))
                                    } else {
                                        t(lang, "Đang tải…", "Loading…").to_string()
                                    },
                                )),
                        )
                        .child(action_btn(
                            "stk-prev-toggle-save",
                            btn_lbl,
                            !is_owned,
                            false,
                            pal,
                            move |_, cx| {
                                actions::picker::toggle_saved_pack(toggle_pack.clone(), cx);
                            },
                        )),
                )
                .child(grid),
        );

    modal_backdrop(
        "sticker-pack-prev-backdrop",
        pal,
        move |_, cx| close_preview(cx),
        card,
    )
}

pub(super) fn render_msg_preview_modal(
    preview: MsgPreviewModalState,
    lang: Lang,
    pal: Palette,
    window: &Window,
    cx: &mut App,
) -> AnyElement {
    let offset = local_offset_for(Some(cx));
    let title = if preview.title.trim().is_empty() {
        t(lang, "Tin nhắn", "Message").to_string()
    } else {
        preview.title.clone()
    };
    let copy_body = if preview.body.trim().is_empty() {
        preview.url.clone()
    } else {
        preview.body.clone()
    };
    let has_url = !preview.url.trim().is_empty();
    let url_open = preview.url.clone();
    let when = if preview.ts > 0 {
        fmt_rel_time(preview.ts, lang, offset)
    } else {
        String::new()
    };

    let mut foot_right = div().flex().items_center().gap(px(8.0));
    if let Some(item) = preview.restore_item.clone() {
        foot_right = foot_right.child(action_btn(
            "mprev-restore",
            t(lang, "Khôi phục & tới tin gốc", "Restore & Jump"),
            true,
            false,
            pal,
            move |_, cx| {
                let reg = AppRegistry::cloned(cx);
                reg.overlay.update(cx, |o, cx| {
                    o.close_modal();
                    o.rail_tab = MainTab::Messages;
                    cx.notify();
                });
                let tid = item.thread_id.clone();
                let mid = item.msg_id.clone();
                let cid = item.cli_id.clone();
                let ts = item.ts;
                actions::message_archive::restore_hidden_msg_now(item.clone(), cx);
                actions::chat::select_thread(tid, cx);
                cx.spawn(async move |cx: &mut AsyncApp| {
                    cx.background_executor()
                        .timer(Duration::from_millis(160))
                        .await;
                    cx.update(|cx| {
                        actions::chat_search::jump_to_msg(ts, mid, cid, cx);
                    });
                })
                .detach();
            },
        ));
    }
    foot_right = foot_right.child(action_btn(
        "mprev-close",
        t(lang, "Đóng", "Close"),
        false,
        false,
        pal,
        move |_, cx| close_active_modal(cx),
    ));

    let flags = AntiPeekFlags::from_app(cx);
    let preview_body_el: Option<AnyElement> = (!preview.body.trim().is_empty()
        && (!has_url || preview.body.trim() != preview.url.trim()))
    .then(|| render_rich_text(&preview.body, 13.5, pal.text, pal, cx));

    let vp = window.viewport_size();
    let max_w = (f32::from(vp.width) - 32.0).max(280.0);
    let max_h = (f32::from(vp.height) - 48.0).max(260.0);

    let sender_label = if when.is_empty() {
        format!("{} {}", t(lang, "Từ", "From"), preview.sender)
    } else {
        format!("{} {} · {when}", t(lang, "Từ", "From"), preview.sender)
    };
    let content_card = div()
        .w_full()
        .min_w(px(0.0))
        .p(px(12.0))
        .rounded(px(Radius::MD))
        .bg(pal.surface2)
        .border_1()
        .border_color(pal.border)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .when(has_url, |el| {
            el.child(
                div()
                    .id("mprev-link")
                    .w_full()
                    .min_w(px(0.0))
                    .text_size(pal.fs(13.0))
                    .text_color(pal.accent_fg)
                    .underline()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        crate::features::open_url_or_group_invite(&url_open, cx);
                    })
                    .child(preview.url.clone()),
            )
        })
        .when_some(preview_body_el, |el, body_el| el.child(body_el));

    let card = div()
        .group("prv-msg-preview")
        .w(px(480.0_f32.min(max_w)))
        .max_w(px(max_w))
        .max_h(px(max_h))
        .rounded(px(Radius::PANEL))
        .bg(pal.sheet_bg())
        .border_1()
        .border_color(pal.border_strong)
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(modal_header(title, pal, move |_, cx| {
            close_active_modal(cx)
        }))
        .child(
            div()
                .id("mprev-body-scroll")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .when(!preview.sender.trim().is_empty(), |el| {
                    el.child(
                        div().flex_shrink_0().child(mask_text_dots(
                            div()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.muted)
                                .child(sender_label)
                                .into_any_element(),
                            "••••••",
                            flags.hide_names,
                            "prv-msg-preview",
                            12.5,
                            pal.muted,
                        )),
                    )
                })
                .child(mask_content_area_full(
                    content_card.into_any_element(),
                    flags.hide_chat,
                    "prv-msg-preview",
                    0.0,
                    Some(masked_media_placeholder(pal, 10.0, 20.0)),
                ))
                .when(!preview.hint.trim().is_empty(), |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .child(icon(IconKind::Info, 13.0, pal.muted))
                            .child(preview.hint.clone()),
                    )
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .px(px(16.0))
                .py(px(12.0))
                .border_t_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .justify_between()
                .child(action_btn(
                    "mprev-copy",
                    t(lang, "Sao chép", "Copy"),
                    false,
                    false,
                    pal,
                    move |_, cx| {
                        actions::message_archive::copy_text(&copy_body, cx);
                    },
                ))
                .child(foot_right),
        );

    modal_backdrop(
        "msg-preview-backdrop",
        pal,
        move |_, cx| close_active_modal(cx),
        card,
    )
}
