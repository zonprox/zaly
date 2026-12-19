//! Sound Settings tab (call ringtones & notification sounds with preview via `zaly_state::actions::media`).

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::{ShellSettings, ShellSettingsPatch};
use zalo_domain::ports::platform::SoundItem;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::badge::pill_badge;
use crate::design::theme::Palette;

use super::super::apply_shell_patch;
use super::super::modal::SettingsModalView;
use super::{ToggleRowProps, toggle_row};

const PLACEHOLDER_FILE: &str = "noti-default.wav";

impl SettingsModalView {
    pub(in crate::features::settings) fn render_sound_tab(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        let ring_count = ringtones.len();
        let noti_count = notis.len();
        let sub = self.sound_sub;
        let list = if sub == 0 { ringtones } else { notis };
        let current_file = if sub == 0 {
            cfg.ringtone.clone()
        } else {
            cfg.noti_sound.clone()
        };

        let on_sub0 = cx.listener(|this, _, _, cx| {
            actions::media::stop_sound_preview(cx);
            this.playing_file = None;
            this.sound_sub = 0;
            cx.notify();
        });
        let on_sub1 = cx.listener(|this, _, _, cx| {
            actions::media::stop_sound_preview(cx);
            this.playing_file = None;
            this.sound_sub = 1;
            cx.notify();
        });

        let mut list_col = div().w_full().flex().flex_col().gap(px(6.0));
        for (idx, item) in list.into_iter().enumerate() {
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
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(pal.green_alpha(if pal.is_dark { 0.16 } else { 0.12 }))
                    .border_1()
                    .border_color(pal.green_alpha(0.34))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.green_fg)
                    .child(icon(IconKind::Check, 11.5, pal.green_fg))
                    .child(t(lang, "Đang dùng", "In Use"))
                    .into_any_element()
            } else {
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "set-snd-pick-{sub}-{idx}"
                    ))))
                    .px(px(12.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .text_size(pal.fs(12.0))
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
                .px(px(11.0))
                .py(px(8.0))
                .rounded(px(12.0))
                .bg(row_bg)
                .border_1()
                .border_color(row_border)
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "set-snd-play-{sub}-{idx}"
                        ))))
                        .size(px(28.0))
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
                            12.0,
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
                        .text_size(pal.fs(13.0))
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
                        .h(px(14.0))
                        .px(px(3.0))
                        .child(div().w(px(3.0)).h(px(7.0)).rounded(px(2.0)).bg(pal.accent2))
                        .child(
                            div()
                                .w(px(3.0))
                                .h(px(14.0))
                                .rounded(px(2.0))
                                .bg(pal.accent2),
                        )
                        .child(
                            div()
                                .w(px(3.0))
                                .h(px(10.0))
                                .rounded(px(2.0))
                                .bg(pal.accent2),
                        )
                        .child(
                            div()
                                .w(px(3.0))
                                .h(px(12.0))
                                .rounded(px(2.0))
                                .bg(pal.accent2),
                        ),
                );
            }

            list_col = list_col.child(row.child(right_el));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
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
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("set-snd-sub-ring")
                            .flex_1()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(10.0))
                            .bg(if sub == 0 {
                                pal.accent_soft
                            } else {
                                pal.surface
                            })
                            .border_1()
                            .border_color(if sub == 0 {
                                pal.accent_border_strong()
                            } else {
                                pal.border
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .hover(move |s| if sub == 0 { s } else { s.bg(pal.surface2) })
                            .on_click(on_sub0)
                            .child(icon(
                                IconKind::Phone,
                                14.0,
                                if sub == 0 { pal.accent_fg } else { pal.muted },
                            ))
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if sub == 0 { pal.accent_fg } else { pal.text2 })
                                    .child(t(lang, "Nhạc chuông", "Ringtones")),
                            )
                            .child(pill_badge(
                                ring_count.to_string(),
                                if sub == 0 {
                                    pal.accent_alpha(0.22)
                                } else {
                                    pal.surface3
                                },
                                if sub == 0 { pal.accent_fg } else { pal.muted },
                            )),
                    )
                    .child(
                        div()
                            .id("set-snd-sub-noti")
                            .flex_1()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(10.0))
                            .bg(if sub == 1 {
                                pal.accent_soft
                            } else {
                                pal.surface
                            })
                            .border_1()
                            .border_color(if sub == 1 {
                                pal.accent_border_strong()
                            } else {
                                pal.border
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .hover(move |s| if sub == 1 { s } else { s.bg(pal.surface2) })
                            .on_click(on_sub1)
                            .child(icon(
                                IconKind::Bell,
                                14.0,
                                if sub == 1 { pal.accent_fg } else { pal.muted },
                            ))
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if sub == 1 { pal.accent_fg } else { pal.text2 })
                                    .child(t(lang, "Thông báo", "Notifications")),
                            )
                            .child(pill_badge(
                                noti_count.to_string(),
                                if sub == 1 {
                                    pal.accent_alpha(0.22)
                                } else {
                                    pal.surface3
                                },
                                if sub == 1 { pal.accent_fg } else { pal.muted },
                            )),
                    ),
            )
            .child(list_col)
            .into_any_element()
    }
}
