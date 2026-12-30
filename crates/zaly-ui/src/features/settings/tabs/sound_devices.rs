//! Audio device popup selectors, noise suppression, speaker chime test, 4s mic A/B compare,
//! and live loopback level meter for Settings -> Audio & Calls.

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, MouseButton, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::call::AudioTestPhase;
use zalo_domain::model::settings::ShellSettings;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::switch::studio_switch;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::super::modal::SettingsModalView;

struct DeviceOptionRowProps {
    key: &'static str,
    idx: usize,
    id: String,
    label: String,
    selected: bool,
    pal: Palette,
}

struct DeviceSelectorProps<'a> {
    key: &'static str,
    title: &'static str,
    ico: IconKind,
    selected_id: &'a str,
    options: Vec<(String, String)>,
    is_open: bool,
    loading: bool,
    lang: Lang,
    pal: Palette,
}

impl SettingsModalView {
    pub(super) fn render_sound_devices_section(
        &mut self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (inputs, outputs, videos, loading, phase, level, record_ready, loopback_ns) = {
            let s = AppRegistry::get(cx).settings.read(cx);
            (
                s.audio_input_devices.clone(),
                s.audio_output_devices.clone(),
                s.video_devices.clone(),
                s.audio_devices_loading,
                s.audio_test_phase,
                s.audio_test_level,
                s.audio_record_ready,
                s.audio_loopback_ns,
            )
        };

        let cam_options: Vec<(String, String)> = videos
            .into_iter()
            .map(|(path, label, is_ir)| {
                let display = if is_ir {
                    format!("{label} (IR)")
                } else {
                    label
                };
                (path, display)
            })
            .collect();

        let mic_sel = self.render_device_selector_row(
            DeviceSelectorProps {
                key: "mic",
                title: t(lang, "Microphone", "Microphone"),
                ico: IconKind::Mic,
                selected_id: &cfg.call_input_device,
                options: inputs,
                is_open: self.audio_device_dropdown == Some("mic"),
                loading,
                lang,
                pal,
            },
            cx,
        );
        let spk_sel = self.render_device_selector_row(
            DeviceSelectorProps {
                key: "speaker",
                title: t(lang, "Loa / Tai nghe", "Speaker / Output"),
                ico: IconKind::Volume,
                selected_id: &cfg.call_output_device,
                options: outputs,
                is_open: self.audio_device_dropdown == Some("speaker"),
                loading,
                lang,
                pal,
            },
            cx,
        );
        let cam_sel = self.render_device_selector_row(
            DeviceSelectorProps {
                key: "camera",
                title: t(lang, "Camera", "Camera"),
                ico: IconKind::Camera,
                selected_id: &cfg.call_camera_device,
                options: cam_options,
                is_open: self.audio_device_dropdown == Some("camera"),
                loading,
                lang,
                pal,
            },
            cx,
        );

        let is_speaker_testing = phase == AudioTestPhase::PlayingSpeaker;
        let is_recording = phase == AudioTestPhase::RecordingMic;
        let is_playing_orig = phase == AudioTestPhase::PlayingOriginal;
        let is_playing_den = phase == AudioTestPhase::PlayingDenoised;
        let is_loopback = phase == AudioTestPhase::Loopback;

        let spk_btn_lbl = if is_speaker_testing {
            t(lang, "Dừng phát", "Stop")
        } else {
            t(lang, "Thử loa", "Test Speaker")
        };

        let rec_btn_lbl = if is_recording {
            t(lang, "Đang ghi 4 giây…", "Recording 4s…")
        } else {
            t(lang, "Ghi âm 4 giây", "Record 4s")
        };

        let monitor_btn_lbl = if is_loopback {
            t(lang, "Dừng nghe thử", "Stop")
        } else {
            t(lang, "Nghe thử trực tiếp", "Start Monitor")
        };

        let meter_pct = (level.clamp(0.0, 1.0) * 100.0).round();
        let meter_color = if level > 0.78 { pal.amber } else { pal.green };

        div()
            .w_full()
            .rounded(px(Radius::LG))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon(IconKind::Sliders, 14.0, pal.accent_fg))
                            .child(
                                div()
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Thiết bị âm thanh & Mic",
                                        "Audio Devices & Mic",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("set-dev-refresh")
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .text_color(pal.text2)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, _, cx| {
                                cx.stop_propagation();
                                actions::call_devices::refresh_audio_video_devices(cx);
                            })
                            .child(icon(IconKind::Refresh, 11.5, pal.muted))
                            .child(t(lang, "Làm mới", "Refresh")),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(mic_sel)
                    .child(spk_sel)
                    .child(cam_sel),
            )
            .child(
                div()
                    .w_full()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.5))
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::BODY))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Lọc nhiễu microphone",
                                        "Microphone Noise Suppression",
                                    )),
                            )
                            .child(div().text_size(pal.fs(TypeScale::CALLOUT)).text_color(pal.muted).child(t(
                                lang,
                                "Giảm tiếng quạt, gõ phím và tạp âm nền trong cuộc gọi",
                                "Reduce fan, keyboard, and ambient background noise during calls",
                            ))),
                    )
                    .child(studio_switch(
                        ElementId::Name(SharedString::from("set-call-ns-sw")),
                        cfg.call_noise_suppression,
                        false,
                        pal,
                        |next, _, cx| {
                            actions::call_devices::set_call_noise_suppression(next, cx);
                        },
                    )),
            )
            .child(
                div()
                    .w_full()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("set-test-speaker-btn")
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(Radius::SM))
                            .bg(if is_speaker_testing {
                                pal.accent
                            } else {
                                pal.surface2
                            })
                            .border_1()
                            .border_color(if is_speaker_testing {
                                pal.accent2
                            } else {
                                pal.border_strong
                            })
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_speaker_testing {
                                pal.accent_ink
                            } else {
                                pal.text
                            })
                            .cursor_pointer()
                            .hover(move |s| {
                                s.bg(if is_speaker_testing {
                                    pal.accent2
                                } else {
                                    pal.surface3
                                })
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                if is_speaker_testing {
                                    actions::call_devices::stop_audio_test(cx);
                                } else {
                                    actions::call_devices::test_speaker_chime(cx);
                                }
                            })
                            .child(icon(
                                if is_speaker_testing {
                                    IconKind::Pause
                                } else {
                                    IconKind::Volume
                                },
                                12.5,
                                if is_speaker_testing {
                                    pal.accent_ink
                                } else {
                                    pal.accent_fg
                                },
                            ))
                            .child(spk_btn_lbl),
                    )
                    .child(
                        div()
                            .id("set-mic-record-btn")
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(Radius::SM))
                            .bg(if is_recording {
                                pal.danger_alpha(0.16)
                            } else {
                                pal.surface2
                            })
                            .border_1()
                            .border_color(if is_recording {
                                pal.danger_alpha(0.45)
                            } else {
                                pal.border_strong
                            })
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_recording {
                                pal.danger_fg
                            } else {
                                pal.text
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                if is_recording {
                                    actions::call_devices::stop_audio_test(cx);
                                } else {
                                    actions::call_devices::start_mic_record_4s(cx);
                                }
                            })
                            .child(icon(
                                IconKind::Mic,
                                12.5,
                                if is_recording {
                                    pal.danger_fg
                                } else {
                                    pal.accent_fg
                                },
                            ))
                            .child(rec_btn_lbl),
                    )
                    .when(record_ready, |d| {
                        d.child(
                            div()
                                .id("set-play-orig-btn")
                                .px(px(9.5))
                                .py(px(6.0))
                                .rounded(px(Radius::SM))
                                .bg(if is_playing_orig {
                                    pal.accent
                                } else {
                                    pal.surface2
                                })
                                .border_1()
                                .border_color(if is_playing_orig {
                                    pal.accent2
                                } else {
                                    pal.border
                                })
                                .flex()
                                .items_center()
                                .gap(px(4.5))
                                .text_size(pal.fs(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_playing_orig {
                                    pal.accent_ink
                                } else {
                                    pal.text2
                                })
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    if is_playing_orig {
                                        actions::call_devices::stop_audio_test(cx);
                                    } else {
                                        actions::call_devices::play_recorded_compare(false, cx);
                                    }
                                })
                                .child(icon(
                                    if is_playing_orig {
                                        IconKind::Pause
                                    } else {
                                        IconKind::Play
                                    },
                                    11.5,
                                    if is_playing_orig {
                                        pal.accent_ink
                                    } else {
                                        pal.text2
                                    },
                                ))
                                .child(t(lang, "Nghe bản gốc", "Play Original")),
                        )
                        .child(
                            div()
                                .id("set-play-den-btn")
                                .px(px(9.5))
                                .py(px(6.0))
                                .rounded(px(Radius::SM))
                                .bg(if is_playing_den {
                                    pal.accent
                                } else {
                                    pal.accent_soft
                                })
                                .border_1()
                                .border_color(pal.accent_border())
                                .flex()
                                .items_center()
                                .gap(px(4.5))
                                .text_size(pal.fs(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_playing_den {
                                    pal.accent_ink
                                } else {
                                    pal.accent_fg
                                })
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.accent_hover()))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    if is_playing_den {
                                        actions::call_devices::stop_audio_test(cx);
                                    } else {
                                        actions::call_devices::play_recorded_compare(true, cx);
                                    }
                                })
                                .child(icon(
                                    if is_playing_den {
                                        IconKind::Pause
                                    } else {
                                        IconKind::Sparkles
                                    },
                                    11.5,
                                    if is_playing_den {
                                        pal.accent_ink
                                    } else {
                                        pal.accent_fg
                                    },
                                ))
                                .child(t(lang, "Nghe đã lọc nhiễu", "Play Noise-Suppressed")),
                        )
                    }),
            )
            .child(
                div()
                    .w_full()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("set-loopback-btn")
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(Radius::SM))
                            .bg(if is_loopback {
                                pal.danger_alpha(0.16)
                            } else {
                                pal.accent_soft
                            })
                            .border_1()
                            .border_color(if is_loopback {
                                pal.danger_alpha(0.45)
                            } else {
                                pal.accent_border()
                            })
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if is_loopback {
                                pal.danger_fg
                            } else {
                                pal.accent_fg
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                if is_loopback {
                                    actions::call_devices::stop_audio_test(cx);
                                } else {
                                    actions::call_devices::start_audio_loopback(cx);
                                }
                            })
                            .child(icon(
                                if is_loopback {
                                    IconKind::Pause
                                } else {
                                    IconKind::Play
                                },
                                11.5,
                                if is_loopback {
                                    pal.danger_fg
                                } else {
                                    pal.accent_fg
                                },
                            ))
                            .child(monitor_btn_lbl),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(140.0))
                            .h(px(8.0))
                            .rounded_full()
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative((meter_pct / 100.0).clamp(0.0, 1.0)))
                                    .rounded_full()
                                    .bg(meter_color),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().text_size(pal.fs(TypeScale::CALLOUT)).text_color(pal.muted).child(t(
                                lang,
                                "Lọc nhiễu thử",
                                "Monitor NS",
                            )))
                            .child(studio_switch(
                                ElementId::Name(SharedString::from("set-loopback-ns-sw")),
                                loopback_ns,
                                false,
                                pal,
                                |next, _, cx| {
                                    actions::call_devices::set_audio_test_noise_suppression(
                                        next, cx,
                                    );
                                },
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_device_selector_row(
        &self,
        props: DeviceSelectorProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let DeviceSelectorProps {
            key,
            title,
            ico,
            selected_id,
            options,
            is_open,
            loading,
            lang,
            pal,
        } = props;

        let default_lbl = t(lang, "Mặc định hệ thống", "System Default");
        let (cur_label, is_disconnected) =
            resolve_device_display_label(selected_id, &options, lang);

        let mut col = div().w_full().flex().flex_col().gap(px(4.0)).child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(145.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(icon(ico, 13.5, pal.accent_fg))
                        .child(
                            div()
                                .text_size(pal.fs(TypeScale::BODY))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text)
                                .truncate()
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "set-dev-pop-{key}"
                        ))))
                        .flex_1()
                        .min_w(px(0.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(if is_open { pal.accent } else { pal.border })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if this.audio_device_dropdown == Some(key) {
                                this.audio_device_dropdown = None;
                            } else {
                                this.audio_device_dropdown = Some(key);
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(pal.fs(12.0))
                                .text_color(pal.text)
                                .truncate()
                                .child(if loading && options.is_empty() {
                                    t(lang, "Đang dò thiết bị…", "Scanning devices…").to_string()
                                } else {
                                    cur_label.clone()
                                }),
                        )
                        .child(icon(
                            if is_open {
                                IconKind::ChevronUp
                            } else {
                                IconKind::ChevronDown
                            },
                            12.5,
                            pal.muted,
                        )),
                ),
        );

        if is_open {
            let mut menu = div()
                .w_full()
                .ml(px(155.0))
                .p(px(6.0))
                .rounded(px(Radius::SM))
                .bg(pal.popover_bg)
                .border_1()
                .border_color(pal.border_strong)
                .flex()
                .flex_col()
                .gap(px(3.0));

            let default_selected = selected_id.trim().is_empty();
            menu = menu.child(self.render_device_option_row(
                DeviceOptionRowProps {
                    key,
                    idx: 9999,
                    id: String::new(),
                    label: default_lbl.to_string(),
                    selected: default_selected,
                    pal,
                },
                cx,
            ));

            if is_disconnected {
                menu = menu.child(self.render_device_option_row(
                    DeviceOptionRowProps {
                        key,
                        idx: 9998,
                        id: selected_id.to_string(),
                        label: cur_label,
                        selected: true,
                        pal,
                    },
                    cx,
                ));
            }

            for (idx, (id, lbl)) in options.into_iter().enumerate() {
                let is_sel = !default_selected && id == selected_id;
                menu = menu.child(self.render_device_option_row(
                    DeviceOptionRowProps {
                        key,
                        idx,
                        id,
                        label: lbl,
                        selected: is_sel,
                        pal,
                    },
                    cx,
                ));
            }
            col = col.child(menu);
        }

        col.into_any_element()
    }

    fn render_device_option_row(
        &self,
        props: DeviceOptionRowProps,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let DeviceOptionRowProps {
            key,
            idx,
            id,
            label,
            selected,
            pal,
        } = props;
        div()
            .id(ElementId::Name(SharedString::from(format!(
                "set-dev-opt-{key}-{idx}"
            ))))
            .w_full()
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(Radius::MENU_ITEM))
            .bg(if selected {
                pal.accent_soft
            } else {
                gpui::transparent_black()
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface3))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.audio_device_dropdown = None;
                match key {
                    "mic" => {
                        actions::call_devices::select_call_device_prefs(
                            Some(id.clone()),
                            None,
                            None,
                            cx,
                        );
                    }
                    "speaker" => {
                        actions::call_devices::select_call_device_prefs(
                            None,
                            Some(id.clone()),
                            None,
                            cx,
                        );
                    }
                    _ => {
                        actions::call_devices::select_call_device_prefs(
                            None,
                            None,
                            Some(id.clone()),
                            cx,
                        );
                    }
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(pal.fs(12.0))
                    .text_color(if selected { pal.accent_fg } else { pal.text })
                    .truncate()
                    .child(label),
            )
            .when(selected, |d| {
                d.child(icon(IconKind::Check, 12.0, pal.accent_fg))
            })
            .into_any_element()
    }
}

pub(super) fn resolve_device_display_label(
    selected_id: &str,
    options: &[(String, String)],
    lang: Lang,
) -> (String, bool) {
    let trimmed = selected_id.trim();
    if trimmed.is_empty() {
        return (
            t(lang, "Mặc định hệ thống", "System Default").to_string(),
            false,
        );
    }
    if let Some((_, lbl)) = options.iter().find(|(id, _)| id == selected_id) {
        return (lbl.clone(), false);
    }
    (
        format!("{trimmed} ({})", t(lang, "Đã ngắt kết nối", "Disconnected")),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disconnected_saved_device_displays_disconnected_suffix_and_preserves_selection() {
        let opts = vec![("usb-mic-1".into(), "USB Mic".into())];
        assert_eq!(
            resolve_device_display_label("", &opts, Lang::En),
            ("System Default".into(), false)
        );
        assert_eq!(
            resolve_device_display_label("usb-mic-1", &opts, Lang::En),
            ("USB Mic".into(), false)
        );
        assert_eq!(
            resolve_device_display_label("hw:CARD=Headset", &opts, Lang::En),
            ("hw:CARD=Headset (Disconnected)".into(), true)
        );
        assert_eq!(
            resolve_device_display_label("hw:CARD=Headset", &opts, Lang::Vi),
            ("hw:CARD=Headset (Đã ngắt kết nối)".into(), true)
        );
    }
}
