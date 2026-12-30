//! Apple macOS System Settings Appearance Studio:
//! - Visual Theme Preview Cards (Dark · Light · System)
//! - 7 Apple Accent Color Presets + Expandable 2D HSV Custom Color Picker
//! - Native Window Material Translucency toggle (macOS Vibrancy / Windows 11 Mica Alt vs. Solid)

use gpui::Role;
use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, MouseButton, SharedString, div, px};
use gpui_component::Sizable as _;
use gpui_component::input::Input;
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::{ShellSettings, ShellSettingsPatch, UI_SCALE_PRESETS};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::stepped_slider::{SteppedSliderStep, stepped_slider};
use crate::design::theme::{Palette, color_from_rgb};
use crate::design::tokens::{
    ACCENT_PRESETS, Elevation, Radius, ThemePreviewColors, TypeScale, contrasting_ink_rgb,
    format_hex_rgb, hsv_to_rgb, parse_hex_rgb, rgb_to_hsv, traffic_light_dots,
};

use super::super::apply_shell_patch;
use super::super::modal::SettingsModalView;
use super::{GroupedToggleRowProps, grouped_toggle_row, section_title};

fn theme_preview_mini(
    dark: bool,
    oled: bool,
    split_system: bool,
    accent: gpui::Hsla,
) -> AnyElement {
    let pv = if oled {
        ThemePreviewColors::oled()
    } else {
        ThemePreviewColors::for_mode(dark)
    };
    let (dot_r, dot_y, dot_g) = traffic_light_dots();
    let show_mac_dots = cfg!(target_os = "macos");
    let inner_r = px((Radius::SM - 1.0).max(2.0));

    let chrome_bar = |bar_color: gpui::Hsla| -> AnyElement {
        if show_mac_dots {
            div()
                .flex()
                .items_center()
                .gap(px(3.0))
                .child(div().size(px(4.5)).rounded_full().bg(dot_r))
                .child(div().size(px(4.5)).rounded_full().bg(dot_y))
                .child(div().size(px(4.5)).rounded_full().bg(dot_g))
                .into_any_element()
        } else {
            div()
                .w(px(18.0))
                .h(px(3.5))
                .rounded_full()
                .bg(bar_color)
                .into_any_element()
        }
    };

    if split_system {
        let light_pv = ThemePreviewColors::for_mode(false);
        return div()
            .w_full()
            .h(px(58.0))
            .rounded(px(Radius::SM))
            .overflow_hidden()
            .border_1()
            .border_color(pv.line)
            .flex()
            .flex_row()
            .child(
                div()
                    .w_1_2()
                    .h_full()
                    .rounded_l(inner_r)
                    .bg(light_pv.win_bg)
                    .p(px(6.0))
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(chrome_bar(pv.auto_light_bar))
                    .child(
                        div()
                            .w(px(34.0))
                            .h(px(7.0))
                            .rounded(px(Radius::XS))
                            .bg(pv.auto_light_bar),
                    )
                    .child(div().w(px(26.0)).h(px(7.0)).rounded_full().bg(accent)),
            )
            .child(
                div()
                    .w_1_2()
                    .h_full()
                    .rounded_r(inner_r)
                    .bg(pv.auto_dark_bg)
                    .p(px(6.0))
                    .flex()
                    .flex_col()
                    .justify_end()
                    .items_end()
                    .gap(px(5.0))
                    .child(
                        div()
                            .w(px(34.0))
                            .h(px(7.0))
                            .rounded(px(Radius::XS))
                            .bg(pv.auto_dark_bar),
                    )
                    .child(div().w(px(28.0)).h(px(7.0)).rounded_full().bg(accent)),
            )
            .into_any_element();
    }

    div()
        .w_full()
        .h(px(58.0))
        .rounded(px(Radius::SM))
        .bg(pv.win_bg)
        .border_1()
        .border_color(pv.line)
        .overflow_hidden()
        .flex()
        .flex_row()
        .child(
            div()
                .w(px(32.0))
                .h_full()
                .rounded_l(inner_r)
                .bg(pv.side_bg)
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(chrome_bar(pv.row_bg))
                .child(
                    div()
                        .w_full()
                        .h(px(5.0))
                        .rounded(px(Radius::XXS))
                        .bg(pv.row_bg),
                )
                .child(
                    div()
                        .w(px(14.0))
                        .h(px(5.0))
                        .rounded(px(Radius::XXS))
                        .bg(pv.row_bg),
                ),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .p(px(7.0))
                .flex()
                .flex_col()
                .justify_between()
                .child(div().w(px(36.0)).h(px(7.0)).rounded_full().bg(pv.row_bg))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_end()
                        .child(div().w(px(38.0)).h(px(8.0)).rounded_full().bg(accent)),
                ),
        )
        .into_any_element()
}

impl SettingsModalView {
    /// Dedicated Appearance tab: theme cards, accent color & display ergonomics,
    /// chat wallpaper studio (with brightness/opacity/blur), and custom UI font selector.
    pub(in crate::features::settings) fn render_appearance_tab(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(section_title(t(lang, "Giao diện", "Appearance"), pal))
            .child(self.render_theme_preview_cards(lang, &cfg.theme, pal))
            .child(self.render_accent_and_material_card(lang, cfg, pal, cx))
            .child(section_title(
                t(lang, "Hình nền & Phông chữ", "Wallpaper & Typography"),
                pal,
            ))
            .child(self.render_wallpaper_card(lang, cfg, pal, cx))
            .child(self.render_font_selector_card(lang, cfg, pal, cx))
            .into_any_element()
    }

    /// Render the Apple System Settings visual theme picker cards (`Auto | Light | Dark | OLED`).
    pub(super) fn render_theme_preview_cards(
        &self,
        lang: Lang,
        cur_theme: &str,
        pal: Palette,
    ) -> AnyElement {
        let cards = [
            (
                "set-theme-system",
                "system",
                t(lang, "Tự động", "Auto"),
                pal.is_dark,
                false,
                true,
            ),
            (
                "set-theme-light",
                "light",
                t(lang, "Sáng", "Light"),
                false,
                false,
                false,
            ),
            (
                "set-theme-dark",
                "dark",
                t(lang, "Tối", "Dark"),
                true,
                false,
                false,
            ),
            (
                "set-theme-oled",
                "oled",
                t(lang, "Đen OLED", "OLED"),
                true,
                true,
                false,
            ),
        ];

        let mut row = div().w_full().flex().items_center().gap(px(10.0));
        for (id, value, label, dark_flag, oled_flag, is_split) in cards {
            let active = cur_theme == value;
            let val_owned = value.to_string();
            let val_key = val_owned.clone();
            row = row.child(
                div()
                    .id(id)
                    .role(Role::RadioButton)
                    .aria_label(label)
                    .aria_selected(active)
                    .focusable()
                    .tab_stop(true)
                    .flex_1()
                    .min_w_0()
                    .p(px(8.0))
                    .rounded(px(Radius::LG))
                    .bg(if active { pal.accent_soft } else { pal.surface })
                    .border_1()
                    .border_color(if active { pal.accent } else { pal.border })
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(7.0))
                    .cursor_pointer()
                    .hover(move |s| if active { s } else { s.bg(pal.surface2) })
                    .active(move |s| s.bg(pal.active_subtle))
                    .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_key_down(move |ev, window, cx| {
                        let k = ev.keystroke.key.as_str();
                        if k == "enter" || k == "space" {
                            cx.stop_propagation();
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    theme: Some(val_key.clone()),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        }
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        apply_shell_patch(
                            ShellSettingsPatch {
                                theme: Some(val_owned.clone()),
                                ..Default::default()
                            },
                            Some(window),
                            cx,
                        );
                    })
                    .child(theme_preview_mini(
                        dark_flag, oled_flag, is_split, pal.accent,
                    ))
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active { pal.accent_fg } else { pal.text2 })
                            .child(label),
                    ),
            );
        }
        row.into_any_element()
    }

    /// Render the Apple System Settings Accent Color swatches + expandable 2D HSV custom picker
    /// and the macOS 27 Window Material Translucency toggle.
    pub(super) fn render_accent_and_material_card(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let cur_accent = cfg.accent_color.trim().to_ascii_lowercase();
        let active_rgb = parse_hex_rgb(&cur_accent).unwrap_or(pal.accent_rgb);
        let active_hex_lbl = if cur_accent.is_empty() {
            format_hex_rgb(pal.accent_rgb)
        } else {
            cur_accent.clone()
        };
        let is_custom =
            !cur_accent.is_empty() && !ACCENT_PRESETS.iter().any(|p| p.setting_value == cur_accent);

        let mut dots = div().flex().items_center().gap(px(8.0));
        for preset in ACCENT_PRESETS {
            let selected = if preset.setting_value.is_empty() {
                cur_accent.is_empty()
            } else {
                cur_accent == preset.setting_value
            };
            let swatch = color_from_rgb(preset.swatch_rgb);
            let check_ink = pal.white();
            let val = preset.setting_value.to_string();
            let tip = if lang.is_en() {
                preset.name_en
            } else {
                preset.name_vi
            };
            dots = dots.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "set-accent-{}",
                        preset.id
                    ))))
                    .size(px(22.0))
                    .rounded_full()
                    .bg(swatch)
                    .border_2()
                    .border_color(if selected {
                        pal.white()
                    } else {
                        gpui::transparent_black()
                    })
                    .shadow(if selected {
                        Elevation::focus_halo(swatch.opacity(0.45))
                    } else {
                        Elevation::control(pal.is_dark)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        let (h, _, _) = rgb_to_hsv(preset.swatch_rgb);
                        this.picker_hue = h;
                        apply_shell_patch(
                            ShellSettingsPatch {
                                accent_color: Some(val.clone()),
                                ..Default::default()
                            },
                            Some(window),
                            cx,
                        );
                    }))
                    .when(selected, |el| {
                        el.child(icon(IconKind::Check, 11.5, check_ink))
                    }),
            );
        }

        let custom_toggle = div()
            .id("set-accent-custom-toggle")
            .h(px(24.0))
            .px(px(8.0))
            .rounded_full()
            .bg(if self.custom_color_open || is_custom {
                pal.accent_soft
            } else {
                pal.surface2
            })
            .border_1()
            .border_color(if self.custom_color_open || is_custom {
                pal.accent_border()
            } else {
                pal.border
            })
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(pal.fs(TypeScale::CAPTION))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if self.custom_color_open || is_custom {
                pal.accent_fg
            } else {
                pal.text2
            })
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface3))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                if !this.custom_color_open {
                    let (h, _, _) = rgb_to_hsv(active_rgb);
                    this.picker_hue = h;
                }
                this.custom_color_open = !this.custom_color_open;
                cx.notify();
            }))
            .child(icon(IconKind::Palette, 12.0, pal.accent_fg))
            .child(t(lang, "Tuỳ chỉnh", "Custom"));

        let mut accent_block = div()
            .w_full()
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .w_full()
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
                                    .child(icon(IconKind::Palette, 15.0, pal.accent_fg)),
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
                                            .child(t(lang, "Màu nhấn", "Accent color")),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::CAPTION))
                                            .text_color(pal.muted)
                                            .child(active_hex_lbl.to_uppercase()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(dots)
                            .child(custom_toggle),
                    ),
            );

        if self.custom_color_open {
            accent_block = accent_block.child(self.render_hsv_2d_picker(lang, active_rgb, pal, cx));
        }

        let (mat_title, mat_desc) = if cfg!(target_os = "macos") {
            (
                t(lang, "Hiệu ứng kính mờ", "Translucent Window Material"),
                t(
                    lang,
                    "Bật hiệu ứng nền trong mờ của macOS; tự tắt khi bật Tăng độ tương phản",
                    "Enable native macOS Vibrancy; disabled automatically in High Contrast",
                ),
            )
        } else if cfg!(target_os = "windows") {
            (
                t(lang, "Hiệu ứng nền kính mờ", "Translucent Window Material"),
                t(
                    lang,
                    "Bật hiệu ứng nền Mica của Windows 11; tự tắt khi bật Tăng độ tương phản",
                    "Enable native Windows 11 Mica; disabled automatically in High Contrast",
                ),
            )
        } else {
            (
                t(lang, "Hiệu ứng nền trong mờ", "Translucent Window Backdrop"),
                t(
                    lang,
                    "Làm mờ nền cửa sổ nếu môi trường desktop hỗ trợ; tự tắt khi bật Tăng độ tương phản",
                    "Enable window blur when supported by your desktop compositor; disabled in High Contrast",
                ),
            )
        };
        let material_row = grouped_toggle_row(
            GroupedToggleRowProps {
                id: "set-window-translucency",
                kind: IconKind::Layers,
                title: mat_title.into(),
                desc: mat_desc.into(),
                checked: cfg.window_translucency && !cfg.high_contrast,
                disabled: cfg.high_contrast,
                with_top_divider: true,
                pal,
            },
            move |next, window, cx| {
                apply_shell_patch(
                    ShellSettingsPatch {
                        window_translucency: Some(next),
                        ..Default::default()
                    },
                    Some(window),
                    cx,
                );
            },
        );

        let high_contrast_row = grouped_toggle_row(
            GroupedToggleRowProps {
                id: "set-high-contrast",
                kind: IconKind::Eye,
                title: t(lang, "Tăng độ tương phản", "Increase Contrast").into(),
                desc: t(
                    lang,
                    "Dùng nền đặc, viền rõ và tỷ lệ tương phản cao hơn cho chữ & nút bấm",
                    "Use opaque surfaces, stronger borders, and elevated contrast for text and controls",
                )
                .into(),
                checked: cfg.high_contrast,
                disabled: false,
                with_top_divider: true,
                pal,
            },
            move |next, window, cx| {
                apply_shell_patch(
                    ShellSettingsPatch {
                        high_contrast: Some(next),
                        ..Default::default()
                    },
                    Some(window),
                    cx,
                );
            },
        );

        let reduce_motion_row = grouped_toggle_row(
            GroupedToggleRowProps {
                id: "set-reduce-motion",
                kind: IconKind::Refresh,
                title: t(lang, "Giảm chuyển động", "Reduce Motion").into(),
                desc: t(
                    lang,
                    "Tắt hiệu ứng trượt panel và hộp thoại (đồng bộ theo cài đặt hệ thống)",
                    "Disable panel and dialog transitions (also respects the OS accessibility setting)",
                )
                .into(),
                checked: cfg.reduce_motion,
                disabled: false,
                with_top_divider: true,
                pal,
            },
            move |next, window, cx| {
                apply_shell_patch(
                    ShellSettingsPatch {
                        reduce_motion: Some(next),
                        ..Default::default()
                    },
                    Some(window),
                    cx,
                );
            },
        );

        let scale_steps: Vec<SteppedSliderStep> = UI_SCALE_PRESETS
            .iter()
            .map(|&pct| SteppedSliderStep {
                id: ElementId::Name(SharedString::from(format!("set-ui-scale-{pct}"))),
                label: SharedString::from(format!("{pct}%")),
            })
            .collect();
        let scale_idx = UI_SCALE_PRESETS
            .iter()
            .enumerate()
            .min_by_key(|(_, pct)| (**pct as i32 - cfg.ui_scale_pct as i32).abs())
            .map(|(ix, _)| ix)
            .unwrap_or(1);
        let zoom_hint = if cfg!(target_os = "macos") {
            "⌘+ / ⌘- / ⌘0"
        } else {
            "Ctrl+ / Ctrl- / Ctrl+0"
        };
        let view_zoom_apply = cx.entity().clone();
        let ui_scale_row = div()
            .w_full()
            .border_t_1()
            .border_color(pal.line_soft)
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::HEADLINE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .child(t(lang, "Thu phóng giao diện", "Interface Zoom")),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CAPTION))
                                    .text_color(pal.muted)
                                    .child(zoom_hint),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .w(px(64.0))
                                    .h(px(26.0))
                                    .px(px(6.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .child(
                                        div().flex_1().min_w_0().child(
                                            Input::new(&self.zoom_input)
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .px(px(0.0))
                                                .small(),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::CAPTION))
                                            .text_color(pal.muted)
                                            .child("%"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("set-ui-scale-apply")
                                    .h(px(26.0))
                                    .px(px(8.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border())
                                    .flex()
                                    .items_center()
                                    .text_size(pal.fs(TypeScale::CAPTION))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent_fg)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent_hover()))
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        view_zoom_apply.update(cx, |this, cx| {
                                            this.submit_manual_zoom(window, cx);
                                        });
                                    })
                                    .child(t(lang, "Áp dụng", "Apply")),
                            ),
                    ),
            )
            .child(stepped_slider(
                "set-ui-scale-slider",
                &self.zoom_slider,
                scale_steps,
                scale_idx,
                false,
                pal,
                |idx, window, cx| {
                    if let Some(&pct) = UI_SCALE_PRESETS.get(idx) {
                        apply_shell_patch(
                            ShellSettingsPatch {
                                ui_scale_pct: Some(pct),
                                ..Default::default()
                            },
                            Some(window),
                            cx,
                        );
                    }
                },
            ));

        div()
            .w_full()
            .rounded(px(Radius::LG))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(accent_block)
            .child(material_row)
            .child(high_contrast_row)
            .child(reduce_motion_row)
            .child(ui_scale_row)
            .into_any_element()
    }

    fn render_hsv_2d_picker(
        &self,
        lang: Lang,
        active_rgb: u32,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let hue = self.picker_hue;
        let (_, cur_s, cur_v) = rgb_to_hsv(active_rgb);

        // 2D Saturation (cols 0..14) × Value (rows 0..8, top bright -> bottom deep)
        let cols = 14usize;
        let rows = 8usize;
        let mut grid = div()
            .w_full()
            .rounded(px(Radius::MD))
            .overflow_hidden()
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col();

        for r in 0..rows {
            let v = 1.0 - (r as f32 / (rows - 1) as f32) * 0.72;
            let mut row_div = div().w_full().h(px(14.0)).flex().flex_row();
            for c in 0..cols {
                let s = 0.14 + (c as f32 / (cols - 1) as f32) * 0.86;
                let cell_rgb = hsv_to_rgb(hue, s, v);
                let cell_hex = format_hex_rgb(cell_rgb);
                let is_near = (s - cur_s).abs() < 0.06 && (v - cur_v).abs() < 0.07;
                row_div = row_div.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "hsv-cell-{r}-{c}"
                        ))))
                        .flex_1()
                        .h_full()
                        .bg(color_from_rgb(cell_rgb))
                        .cursor_pointer()
                        .when(is_near, |el| {
                            el.border_2()
                                .border_color(color_from_rgb(contrasting_ink_rgb(cell_rgb)))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    accent_color: Some(cell_hex.clone()),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        }),
                );
            }
            grid = grid.child(row_div);
        }

        // Hue spectrum bar (24 steps covering 0..360 deg)
        let hue_steps = 24usize;
        let mut hue_bar = div()
            .w_full()
            .h(px(14.0))
            .rounded_full()
            .overflow_hidden()
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_row();
        for idx in 0..hue_steps {
            let h_val = (idx as f32 / hue_steps as f32) * 360.0;
            let stop_rgb = hsv_to_rgb(h_val, 0.90, 0.96);
            let is_cur_h = (hue - h_val).abs() < 10.0;
            hue_bar = hue_bar.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "hsv-hue-{idx}"
                    ))))
                    .flex_1()
                    .h_full()
                    .bg(color_from_rgb(stop_rgb))
                    .cursor_pointer()
                    .when(is_cur_h, |el| el.border_2().border_color(pal.white()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.picker_hue = h_val;
                        let next_rgb = hsv_to_rgb(h_val, cur_s.max(0.55), cur_v.max(0.65));
                        apply_shell_patch(
                            ShellSettingsPatch {
                                accent_color: Some(format_hex_rgb(next_rgb)),
                                ..Default::default()
                            },
                            Some(window),
                            cx,
                        );
                        cx.notify();
                    })),
            );
        }

        div()
            .w_full()
            .p(px(10.0))
            .rounded(px(Radius::MD))
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.line_soft)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(grid)
            .child(hue_bar)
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
                            .gap(px(8.0))
                            .child(
                                div()
                                    .size(px(18.0))
                                    .rounded_full()
                                    .bg(color_from_rgb(active_rgb))
                                    .border_1()
                                    .border_color(pal.border_strong),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CAPTION))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text2)
                                    .child(format_hex_rgb(active_rgb).to_uppercase()),
                            ),
                    )
                    .child(
                        div()
                            .id("hsv-reset-default")
                            .min_h(px(28.0))
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(pal.surface3)
                            .text_size(pal.fs(TypeScale::CAPTION))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text2)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.hover_subtle).text_color(pal.text))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.picker_hue = 211.0;
                                apply_shell_patch(
                                    ShellSettingsPatch {
                                        accent_color: Some(String::new()),
                                        ..Default::default()
                                    },
                                    Some(window),
                                    cx,
                                );
                            }))
                            .child(t(lang, "Mặc định Apple Blue", "Reset to Apple Blue")),
                    ),
            )
            .into_any_element()
    }
}
