//! Inline chat wallpaper picker (presets, custom image, opacity/blur, per-thread reset)
//! and custom `.ttf`/`.otf` UI font family selector for Settings -> Appearance.

use accesskit::Role;
use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, MouseButton, SharedString, div, px};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::ShellSettings;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::stepped_slider::{SteppedSliderStep, stepped_slider};
use crate::design::primitives::switch::studio_switch;
use crate::design::theme::{
    Palette, WALLPAPER_PRESETS, platform_ui_font_family, wallpaper_preset_stops,
};
use crate::design::tokens::{Elevation, Radius, TypeScale};

use super::super::modal::SettingsModalView;

const WP_OPACITY_STEPS: &[f32] = &[0.15, 0.25, 0.35, 0.50, 0.70, 0.85, 1.0];
const WP_BRIGHTNESS_STEPS: &[f32] = &[0.50, 0.65, 0.80, 1.00, 1.15, 1.30, 1.45];

impl SettingsModalView {
    /// Inline wallpaper picker row (built-in gradient presets, custom image file, opacity/blur,
    /// and per-thread override reset).
    pub(super) fn render_wallpaper_card(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let wp = &cfg.wallpaper;
        let active_thread_id = AppRegistry::get(cx).conversation.read(cx).active.clone();
        let active_thread_has_wp = active_thread_id
            .as_deref()
            .is_some_and(|tid| wp.per_thread.contains_key(tid));
        let has_global_custom = wp
            .global_path
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        let active_preset = wp.global_preset.as_deref().unwrap_or("");
        let has_any_global = has_global_custom || !active_preset.is_empty();

        let mut presets_row = div().flex().items_center().gap(px(6.0)).flex_wrap();
        let default_active = !has_any_global;
        presets_row = presets_row.child(
            div()
                .id("set-wp-preset-none")
                .role(Role::RadioButton)
                .aria_label(t(lang, "Mặc định", "Default"))
                .aria_selected(default_active)
                .size(px(26.0))
                .rounded(px(Radius::SM))
                .bg(pal.chat_bg)
                .border_2()
                .border_color(if default_active {
                    pal.accent
                } else {
                    pal.border_strong
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .tooltip(move |w, cx| {
                    Tooltip::new(t(lang, "Nền mặc định", "Default solid")).build(w, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                    actions::wallpaper::clear_wallpaper(None, cx);
                })
                .when(default_active, |el| {
                    el.child(icon(IconKind::Check, 12.0, pal.accent_fg))
                }),
        );

        for preset in WALLPAPER_PRESETS {
            let selected = !has_global_custom && active_preset.eq_ignore_ascii_case(preset.id);
            let stops = wallpaper_preset_stops(preset.id, pal.is_dark)
                .unwrap_or((pal.surface2, pal.chat_bg));
            let pid = preset.id.to_string();
            let tip = if lang.is_en() {
                preset.name_en
            } else {
                preset.name_vi
            };
            presets_row = presets_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "set-wp-preset-{}",
                        preset.id
                    ))))
                    .role(Role::RadioButton)
                    .aria_label(tip)
                    .aria_selected(selected)
                    .size(px(26.0))
                    .rounded(px(Radius::SM))
                    .bg(gpui::linear_gradient(
                        145.0,
                        gpui::linear_color_stop(stops.0, 0.0),
                        gpui::linear_color_stop(stops.1, 1.0),
                    ))
                    .border_2()
                    .border_color(if selected { pal.accent } else { pal.border })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::wallpaper::set_wallpaper_preset(Some(pid.clone()), cx);
                    })
                    .when(selected, |el| {
                        el.child(icon(IconKind::Check, 12.0, pal.white()))
                    }),
            );
        }

        let pick_btn = div()
            .id("set-wp-pick-file")
            .h(px(26.0))
            .px(px(9.0))
            .rounded(px(Radius::SM))
            .bg(pal.accent_soft)
            .border_1()
            .border_color(pal.accent_border())
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(pal.fs(TypeScale::CAPTION))
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.accent_fg)
            .cursor_pointer()
            .hover(move |s| s.bg(pal.accent_hover()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| {
                cx.stop_propagation();
                actions::wallpaper::pick_and_set_wallpaper(None, cx);
            })
            .child(icon(IconKind::Image, 12.5, pal.accent_fg))
            .child(t(lang, "Chọn ảnh…", "Choose image…"));

        let reset_btn = has_any_global.then(|| {
            div()
                .id("set-wp-reset-global")
                .h(px(26.0))
                .px(px(8.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .text_size(pal.fs(TypeScale::CAPTION))
                .text_color(pal.muted)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3).text_color(pal.text))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                    actions::wallpaper::clear_wallpaper(None, cx);
                })
                .child(t(lang, "Đặt lại", "Reset"))
        });

        let op_idx = WP_OPACITY_STEPS
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                ((**a - wp.opacity).abs())
                    .partial_cmp(&((**b - wp.opacity).abs()))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(ix, _)| ix)
            .unwrap_or(2);
        let op_steps: Vec<SteppedSliderStep> = WP_OPACITY_STEPS
            .iter()
            .map(|&v| SteppedSliderStep {
                id: ElementId::Name(SharedString::from(format!(
                    "set-wp-op-{}",
                    (v * 100.0).round() as u32
                ))),
                label: SharedString::from(format!("{}%", (v * 100.0).round() as u32)),
            })
            .collect();
        let wp_blur_cur = wp.blur;
        let wp_opacity_cur = wp.opacity;
        let wp_brightness_cur = wp.brightness;
        let br_idx = WP_BRIGHTNESS_STEPS
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (*a - wp_brightness_cur)
                    .abs()
                    .total_cmp(&(*b - wp_brightness_cur).abs())
            })
            .map(|(i, _)| i)
            .unwrap_or(3);
        let br_steps: Vec<SteppedSliderStep> = WP_BRIGHTNESS_STEPS
            .iter()
            .map(|v| SteppedSliderStep {
                id: ElementId::Name(SharedString::from(format!(
                    "set-wp-br-{}",
                    (v * 100.0).round() as u32
                ))),
                label: SharedString::from(format!("{}%", (v * 100.0).round() as u32)),
            })
            .collect();

        let mut card = div()
            .w_full()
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
                    .px(px(14.0))
                    .py(px(12.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .flex_wrap()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(28.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.accent_soft)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(IconKind::Image, 15.0, pal.accent_fg)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::HEADLINE))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text)
                                            .child(t(
                                                lang,
                                                "Hình nền cuộc trò chuyện",
                                                "Chat wallpaper",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::CAPTION))
                                            .text_color(pal.muted)
                                            .child(if has_global_custom {
                                                t(
                                                    lang,
                                                    "Ảnh tuỳ chỉnh đang bật",
                                                    "Custom image active",
                                                )
                                            } else if !active_preset.is_empty() {
                                                t(
                                                    lang,
                                                    "Mẫu màu nền đang bật",
                                                    "Gradient preset active",
                                                )
                                            } else {
                                                t(lang, "Mặc định theo giao diện", "Theme default")
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_wrap()
                            .child(presets_row)
                            .child(pick_btn)
                            .when_some(reset_btn, |d, btn| d.child(btn)),
                    ),
            );

        if has_any_global || active_thread_has_wp {
            card = card.child(
                div()
                    .w_full()
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CALLOUT))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text2)
                                    .child(t(lang, "Độ đậm hình nền", "Wallpaper opacity")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::CAPTION))
                                            .text_color(pal.muted)
                                            .child(t(lang, "Làm mờ nền", "Blur")),
                                    )
                                    .child(studio_switch(
                                        "set-wp-blur-sw",
                                        wp_blur_cur,
                                        false,
                                        pal,
                                        move |next, _, cx| {
                                            actions::wallpaper::set_wallpaper_style(
                                                wp_opacity_cur,
                                                next,
                                                cx,
                                            );
                                        },
                                    )),
                            ),
                    )
                    .child(stepped_slider(
                        "set-wp-opacity-slider",
                        &self.wp_opacity_slider,
                        op_steps,
                        op_idx,
                        false,
                        pal,
                        move |idx, _, cx| {
                            if let Some(&op) = WP_OPACITY_STEPS.get(idx) {
                                actions::wallpaper::set_wallpaper_style(op, wp_blur_cur, cx);
                            }
                        },
                    ))
                    .child(
                        div()
                            .w_full()
                            .pt(px(6.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CALLOUT))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text2)
                                    .child(t(lang, "Độ sáng hình nền", "Wallpaper Brightness")),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CAPTION))
                                    .text_color(pal.muted)
                                    .child(format!(
                                        "{}%",
                                        (wp_brightness_cur * 100.0).round() as u32
                                    )),
                            ),
                    )
                    .child(stepped_slider(
                        "set-wp-brightness-slider",
                        &self.wp_brightness_slider,
                        br_steps,
                        br_idx,
                        false,
                        pal,
                        move |idx, _, cx| {
                            if let Some(&br) = WP_BRIGHTNESS_STEPS.get(idx) {
                                actions::wallpaper::set_wallpaper_brightness(br, cx);
                            }
                        },
                    )),
            );
        }

        if let Some(tid) = active_thread_id {
            let tid_pick = tid.clone();
            let tid_clear = tid;
            card = card.child(
                div()
                    .w_full()
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .text_color(pal.text2)
                            .child(if active_thread_has_wp {
                                t(
                                    lang,
                                    "Hội thoại hiện tại đang dùng ảnh nền riêng",
                                    "Active chat has a custom wallpaper",
                                )
                            } else {
                                t(
                                    lang,
                                    "Hình nền riêng cho hội thoại đang mở",
                                    "Per-chat wallpaper for active conversation",
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("set-wp-thread-pick")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(pal.fs(TypeScale::CAPTION))
                                    .text_color(pal.text2)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        actions::wallpaper::pick_and_set_wallpaper(
                                            Some(tid_pick.clone()),
                                            cx,
                                        );
                                    })
                                    .child(t(lang, "Chọn riêng…", "Set for chat…")),
                            )
                            .when(active_thread_has_wp, |d| {
                                d.child(
                                    div()
                                        .id("set-wp-thread-reset")
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(Radius::SM))
                                        .bg(pal.danger_alpha(0.12))
                                        .border_1()
                                        .border_color(pal.danger_alpha(0.28))
                                        .text_size(pal.fs(TypeScale::CAPTION))
                                        .text_color(pal.danger_fg)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.danger_alpha(0.20)))
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            actions::wallpaper::clear_wallpaper(
                                                Some(tid_clear.clone()),
                                                cx,
                                            );
                                        })
                                        .child(t(lang, "Gỡ nền riêng", "Reset chat")),
                                )
                            }),
                    ),
            );
        }

        card.into_any_element()
    }

    /// Custom `.ttf`/`.otf` UI font family selector with off-UI-thread scanning and instant apply.
    pub(super) fn render_font_selector_card(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let active_font = cfg
            .ui_font_family
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let default_lbl = if cfg!(target_os = "macos") {
            t(
                lang,
                "Mặc định hệ thống (SF Pro)",
                "System Default (SF Pro)",
            )
        } else {
            t(lang, "Mặc định (Inter)", "Default (Inter)")
        };
        let active_lbl = active_font
            .clone()
            .unwrap_or_else(|| default_lbl.to_string());
        let view_toggle = cx.entity().clone();
        let view_import = cx.entity().clone();

        let mut card = div()
            .w_full()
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
                    .px(px(14.0))
                    .py(px(11.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(28.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.accent_soft)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(IconKind::FormatAa, 15.0, pal.accent_fg)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::HEADLINE))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text)
                                            .child(t(
                                                lang,
                                                "Phông chữ giao diện (.ttf)",
                                                "UI Font Family (.ttf)",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::CAPTION))
                                            .text_color(pal.muted)
                                            .child(active_lbl.clone()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(active_font.is_some(), |d| {
                                d.child(
                                    div()
                                        .id("set-font-reset-default")
                                        .role(Role::Button)
                                        .focusable()
                                        .tab_stop(true)
                                        .h(px(28.0))
                                        .px(px(9.0))
                                        .rounded(px(Radius::SM))
                                        .bg(pal.surface2)
                                        .border_1()
                                        .border_color(pal.border)
                                        .flex()
                                        .items_center()
                                        .text_size(pal.fs(TypeScale::CAPTION))
                                        .text_color(pal.muted)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.surface3).text_color(pal.text))
                                        .active(move |s| s.bg(pal.active_subtle))
                                        .focus_visible(move |s| {
                                            s.shadow(Elevation::focus_halo(pal.accent_ring()))
                                        })
                                        .on_click(|_, _, cx| {
                                            cx.stop_propagation();
                                            actions::appearance::apply_ui_font_family(None, cx);
                                        })
                                        .child(t(lang, "Mặc định", "Default")),
                                )
                            })
                            .child(
                                div()
                                    .id("set-font-import-ttf")
                                    .role(Role::Button)
                                    .aria_label(t(
                                        lang,
                                        "Nhập tệp phông chữ .ttf hoặc .otf",
                                        "Import .ttf or .otf Font File",
                                    ))
                                    .focusable()
                                    .tab_stop(true)
                                    .h(px(28.0))
                                    .px(px(9.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(pal.fs(TypeScale::CAPTION))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text2)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3).text_color(pal.text))
                                    .active(move |s| s.bg(pal.active_subtle))
                                    .focus_visible(move |s| {
                                        s.shadow(Elevation::focus_halo(pal.accent_ring()))
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let view_refresh = view_import.clone();
                                        actions::appearance::pick_and_import_custom_font(
                                            move |_family, cx| {
                                                view_refresh.update(cx, |this, cx| {
                                                    this.available_fonts.clear();
                                                    this.fonts_loaded = false;
                                                    this.ensure_fonts_loaded(cx);
                                                    cx.notify();
                                                });
                                            },
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Plus, 12.0, pal.muted))
                                    .child(t(lang, "Nhập .ttf…", "Import .ttf…")),
                            )
                            .child(
                                div()
                                    .id("set-font-picker-toggle")
                                    .role(Role::Button)
                                    .focusable()
                                    .tab_stop(true)
                                    .h(px(28.0))
                                    .px(px(10.0))
                                    .rounded(px(Radius::SM))
                                    .bg(if self.font_picker_open {
                                        pal.accent_soft
                                    } else {
                                        pal.surface2
                                    })
                                    .border_1()
                                    .border_color(if self.font_picker_open {
                                        pal.accent_border()
                                    } else {
                                        pal.border
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(pal.fs(TypeScale::CALLOUT))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if self.font_picker_open {
                                        pal.accent_fg
                                    } else {
                                        pal.text
                                    })
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .active(move |s| s.bg(pal.active_subtle))
                                    .focus_visible(move |s| {
                                        s.shadow(Elevation::focus_halo(pal.accent_ring()))
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        view_toggle.update(cx, |this, cx| {
                                            this.font_picker_open = !this.font_picker_open;
                                            if this.font_picker_open {
                                                this.ensure_fonts_loaded(cx);
                                            }
                                            cx.notify();
                                        });
                                    })
                                    .child(t(lang, "Chọn phông…", "Choose font…"))
                                    .child(icon(
                                        if self.font_picker_open {
                                            IconKind::ChevronUp
                                        } else {
                                            IconKind::ChevronDown
                                        },
                                        12.0,
                                        pal.muted,
                                    )),
                            ),
                    ),
            );

        if self.font_picker_open {
            let mut list = div()
                .id("set-font-list")
                .w_full()
                .max_h(px(180.0))
                .border_t_1()
                .border_color(pal.line_soft)
                .overflow_y_scroll()
                .p(px(8.0))
                .flex()
                .flex_col()
                .gap(px(3.0));

            let is_default_sel = active_font.is_none();
            let v_def = cx.entity().clone();
            list = list.child(
                div()
                    .id("set-font-opt-default")
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(Radius::SM))
                    .bg(if is_default_sel {
                        pal.accent_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(if is_default_sel {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_default_sel {
                        pal.accent_fg
                    } else {
                        pal.text
                    })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface2))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::appearance::apply_ui_font_family(None, cx);
                        v_def.update(cx, |this, cx| {
                            this.font_picker_open = false;
                            cx.notify();
                        });
                    })
                    .child(format!("{default_lbl} ({})", platform_ui_font_family()))
                    .when(is_default_sel, |d| {
                        d.child(icon(IconKind::Check, 13.0, pal.accent_fg))
                    }),
            );

            if self.fonts_loading {
                list = list.child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .text_size(pal.fs(TypeScale::CAPTION))
                        .text_color(pal.muted)
                        .child(t(
                            lang,
                            "Đang quét phông chữ hệ thống…",
                            "Scanning system fonts…",
                        )),
                );
            } else if self.available_fonts.is_empty() {
                list = list.child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .text_size(pal.fs(TypeScale::CAPTION))
                        .text_color(pal.muted)
                        .child(t(
                            lang,
                            "Không tìm thấy phông .ttf/.otf bổ sung",
                            "No additional .ttf/.otf fonts found",
                        )),
                );
            } else {
                for (ix, fam) in self.available_fonts.iter().enumerate() {
                    let is_sel = active_font
                        .as_deref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(fam));
                    let fam_apply = fam.clone();
                    let v_sel = cx.entity().clone();
                    list = list.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "set-font-opt-{ix}"
                            ))))
                            .w_full()
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(Radius::SM))
                            .bg(if is_sel {
                                pal.accent_soft
                            } else {
                                gpui::transparent_black()
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .font_weight(if is_sel {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_sel { pal.accent_fg } else { pal.text })
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface2))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::appearance::apply_ui_font_family(
                                    Some(fam_apply.clone()),
                                    cx,
                                );
                                v_sel.update(cx, |this, cx| {
                                    this.font_picker_open = false;
                                    cx.notify();
                                });
                            })
                            .child(fam.clone())
                            .when(is_sel, |d| {
                                d.child(icon(IconKind::Check, 13.0, pal.accent_fg))
                            }),
                    );
                }
            }

            card = card.child(list);
        }

        card.into_any_element()
    }
}
