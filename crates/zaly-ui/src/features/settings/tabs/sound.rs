//! Audio & Calls Settings tab:
//! - Section (a) Devices & Testing (delegated to `sound_devices.rs` and `sound_video.rs`)
//! - Section (b) Ringtones & Notifications with master toggles, side-by-side lists,
//!   and auto-scroll to active ringtone/notification sound on tab open.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, FontWeight, ScrollHandle, SharedString, div, point, px,
};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::{ShellSettings, ShellSettingsPatch};
use zalo_domain::ports::platform::SoundItem;
use zaly_state::AppRegistry;

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::badge::pill_badge;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::super::apply_shell_patch;
use super::super::modal::SettingsModalView;
use super::{ToggleRowProps, section_title, toggle_row};

const PLACEHOLDER_FILE: &str = "noti-default.wav";
const SOUND_ROW_STRIDE_PX: f32 = 49.0;

struct SoundColumnProps<'a> {
    col_id: &'static str,
    sub: usize,
    header_icon: IconKind,
    header_label: &'static str,
    items: Vec<SoundItem>,
    current_file: &'a str,
    scroll: &'a ScrollHandle,
    auto_scroll: bool,
    lang: Lang,
    pal: Palette,
}

impl SettingsModalView {
    fn render_sound_column(
        &self,
        props: SoundColumnProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let SoundColumnProps {
            col_id,
            sub,
            header_icon,
            header_label,
            items,
            current_file,
            scroll,
            auto_scroll,
            lang,
            pal,
        } = props;
        let count = items.len();
        let selected_idx = items
            .iter()
            .position(|item| item.file == current_file)
            .unwrap_or(0);
        if auto_scroll {
            let offset_y = (selected_idx as f32 * SOUND_ROW_STRIDE_PX - 140.0).max(0.0);
            scroll.set_offset(point(px(0.0), px(-offset_y)));
        }

        let mut list_col = div().w_full().flex().flex_col().gap(px(6.0));
        for (idx, item) in items.into_iter().enumerate() {
            let is_selected = current_file == item.file;
            let preview_file = if item.file.is_empty() {
                "ringtone-marimba.mp3".to_string()
            } else {
                item.file.clone()
            };
            let preview_key = format!("{sub}:{preview_file}");
            let is_playing = self.playing_file.as_deref() == Some(preview_key.as_str());
            let file_val = item.file.clone();

            let on_play = cx.listener(move |this, _, _, cx| {
                this.toggle_sound_preview(preview_key.clone(), preview_file.clone(), cx);
            });

            let (row_bg, row_border) = if is_playing {
                (pal.accent_soft, pal.accent_border_strong())
            } else if is_selected {
                (
                    pal.green_alpha(if pal.is_dark { 0.08 } else { 0.06 }),
                    pal.green_alpha(0.34),
                )
            } else {
                (pal.surface, pal.border)
            };

            let right_el: AnyElement = if is_selected {
                div()
                    .px(px(9.0))
                    .py(px(3.5))
                    .rounded_full()
                    .bg(pal.green_alpha(if pal.is_dark { 0.16 } else { 0.12 }))
                    .border_1()
                    .border_color(pal.green_alpha(0.34))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.green_fg)
                    .child(icon(IconKind::Check, 11.0, pal.green_fg))
                    .child(t(lang, "Đang dùng", "In Use"))
                    .into_any_element()
            } else {
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "set-snd-pick-{sub}-{idx}"
                    ))))
                    .px(px(10.0))
                    .py(px(3.5))
                    .rounded_full()
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text2)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent_soft).text_color(pal.accent_fg))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let patch = if sub == 0 {
                            ShellSettingsPatch {
                                ringtone: Some(file_val.clone()),
                                ..Default::default()
                            }
                        } else {
                            ShellSettingsPatch {
                                noti_sound: Some(file_val.clone()),
                                ..Default::default()
                            }
                        };
                        apply_shell_patch(patch, Some(window), cx);
                    })
                    .child(t(lang, "Chọn", "Select"))
                    .into_any_element()
            };

            let mut row = div()
                .w_full()
                .px(px(10.0))
                .py(px(7.5))
                .rounded(px(Radius::MD))
                .bg(row_bg)
                .border_1()
                .border_color(row_border)
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "set-snd-play-{sub}-{idx}"
                        ))))
                        .size(px(26.0))
                        .rounded_full()
                        .bg(if is_playing { pal.accent } else { pal.surface2 })
                        .border_1()
                        .border_color(if is_playing { pal.accent2 } else { pal.border })
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(if is_playing {
                                pal.accent2
                            } else {
                                pal.accent_soft
                            })
                        })
                        .on_click(on_play)
                        .child(icon(
                            if is_playing {
                                IconKind::Pause
                            } else {
                                IconKind::Play
                            },
                            11.5,
                            if is_playing {
                                pal.accent_ink
                            } else {
                                pal.text2
                            },
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(pal.fs(TypeScale::BODY))
                        .font_weight(if is_selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(pal.text)
                        .truncate()
                        .child(item.name),
                );

            if is_playing {
                row = row.child(
                    div()
                        .flex()
                        .items_end()
                        .gap(px(2.0))
                        .h(px(12.0))
                        .px(px(2.0))
                        .child(
                            div()
                                .w(px(2.5))
                                .h(px(6.0))
                                .rounded(px(Radius::XXS))
                                .bg(pal.accent2),
                        )
                        .child(
                            div()
                                .w(px(2.5))
                                .h(px(12.0))
                                .rounded(px(Radius::XXS))
                                .bg(pal.accent2),
                        )
                        .child(
                            div()
                                .w(px(2.5))
                                .h(px(9.0))
                                .rounded(px(Radius::XXS))
                                .bg(pal.accent2),
                        ),
                );
            }

            list_col = list_col.child(row.child(right_el));
        }

        div()
            .flex_1()
            .min_w(px(240.0))
            .rounded(px(Radius::LG))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .bg(pal.surface2)
                    .border_b_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon(header_icon, 14.0, pal.accent_fg))
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::BODY))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(header_label),
                            ),
                    )
                    .child(pill_badge(count.to_string(), pal.surface3, pal.muted)),
            )
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(390.0))
                    .child(
                        div()
                            .id(col_id)
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(scroll)
                            .p(px(10.0))
                            .child(list_col),
                    )
                    .child(Scrollbar::vertical(scroll).mode(ScrollbarMode::Always)),
            )
            .into_any_element()
    }

    pub(in crate::features::settings) fn render_sound_tab(
        &mut self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let do_scroll = self.sound_scroll_pending;
        if do_scroll {
            self.sound_scroll_pending = false;
            AppRegistry::cloned(cx).settings.update(cx, |s, _| {
                s.sound_scroll_pending = false;
            });
        }

        let devices_card = self.render_sound_devices_section(lang, cfg, pal, cx);
        let video_card = self.render_sound_video_section(lang, cfg, pal, cx);

        let (ringtones, notis) = {
            let reg = AppRegistry::get(cx);
            let mut ringtones = reg.list_sounds("ringtone-", lang);
            ringtones.insert(
                0,
                SoundItem {
                    file: String::new(),
                    name: t(lang, "Mặc định (Marimba)", "Default (Marimba)").into(),
                },
            );
            let mut notis: Vec<SoundItem> = reg
                .list_sounds("noti-", lang)
                .into_iter()
                .filter(|i| i.file != PLACEHOLDER_FILE)
                .collect();
            if notis.is_empty() {
                notis.push(SoundItem {
                    file: PLACEHOLDER_FILE.to_string(),
                    name: t(lang, "Mặc định (Ding)", "Default (Ding)").into(),
                });
            }
            (ringtones, notis)
        };

        let ring_col = self.render_sound_column(
            SoundColumnProps {
                col_id: "set-snd-scroll-ring",
                sub: 0,
                header_icon: IconKind::Phone,
                header_label: t(lang, "Nhạc chuông cuộc gọi", "Call Ringtones"),
                items: ringtones,
                current_file: &cfg.ringtone,
                scroll: &self.sound_ring_scroll,
                auto_scroll: do_scroll,
                lang,
                pal,
            },
            cx,
        );
        let noti_col = self.render_sound_column(
            SoundColumnProps {
                col_id: "set-snd-scroll-noti",
                sub: 1,
                header_icon: IconKind::Bell,
                header_label: t(lang, "Âm thanh thông báo", "Notification Sounds"),
                items: notis,
                current_file: &cfg.noti_sound,
                scroll: &self.sound_noti_scroll,
                auto_scroll: do_scroll,
                lang,
                pal,
            },
            cx,
        );

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title(
                t(lang, "Thiết bị & Kiểm tra", "Devices & Testing"),
                pal,
            ))
            .child(devices_card)
            .child(video_card)
            .child(div().mt(px(6.0)).child(section_title(
                t(lang, "Nhạc chuông & Thông báo", "Ringtones & Notifications"),
                pal,
            )))
            .child(toggle_row(
                ToggleRowProps {
                    id: "set-sound-master",
                    kind: IconKind::Volume,
                    title: t(
                        lang,
                        "Bật âm báo tin nhắn & nhạc chuông cuộc gọi",
                        "Enable Message Alerts & Call Ringtones",
                    )
                    .into(),
                    desc: t(
                        lang,
                        "Phát âm thanh khi có tin nhắn mới hoặc cuộc gọi đến",
                        "Play audio for incoming messages and calls",
                    )
                    .into(),
                    checked: cfg.sound,
                    disabled: false,
                    pal,
                },
                move |v, window, cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            sound: Some(v),
                            ..Default::default()
                        },
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(toggle_row(
                ToggleRowProps {
                    id: "set-sound-active-chat",
                    kind: IconKind::Bell,
                    title: t(
                        lang,
                        "Phát âm báo ngay trong cuộc trò chuyện đang mở",
                        "Play Alert Sound in Active Chat",
                    )
                    .into(),
                    desc: t(
                        lang,
                        "Tắt để tránh tiếng thông báo khi bạn đang xem trực tiếp cuộc trò chuyện",
                        "Turn off to keep notifications quiet while viewing the open conversation",
                    )
                    .into(),
                    checked: cfg.sound_in_active_chat,
                    disabled: !cfg.sound,
                    pal,
                },
                move |v, window, cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            sound_in_active_chat: Some(v),
                            ..Default::default()
                        },
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(12.0))
                    .child(ring_col)
                    .child(noti_col),
            )
            .into_any_element()
    }
}
