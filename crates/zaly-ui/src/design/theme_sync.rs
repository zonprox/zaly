//! Synchronization bridge between Zaly's [`Palette`] and `gpui_component::Theme`.

use gpui::{App, Hsla, Window, px};
use gpui_component::scroll::ScrollbarMode;
use gpui_component::{Theme, ThemeMode};
use zaly_state::{AppRegistry, SettingsStore};

use crate::design::tokens::{
    Radius, composite_rgb, f32_to_rgb, hsv_to_rgb, rgb_to_hsv, wcag_contrast_ratio,
};

use super::{Palette, hex, hexa, is_light_theme, palette_for_theme_options, resolve_is_dark};

/// Built-in gradient chat wallpaper preset metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WallpaperPreset {
    pub id: &'static str,
    pub name_vi: &'static str,
    pub name_en: &'static str,
    pub dark_top_rgb: u32,
    pub dark_bottom_rgb: u32,
    pub light_top_rgb: u32,
    pub light_bottom_rgb: u32,
}

/// Curated built-in gradient wallpaper presets shared between Settings and ChatPane.
pub const WALLPAPER_PRESETS: &[WallpaperPreset] = &[
    WallpaperPreset {
        id: "ocean",
        name_vi: "Đại dương",
        name_en: "Ocean",
        dark_top_rgb: 0x0a192f,
        dark_bottom_rgb: 0x112d4e,
        light_top_rgb: 0xdbeafe,
        light_bottom_rgb: 0xeff6ff,
    },
    WallpaperPreset {
        id: "forest",
        name_vi: "Rừng xanh",
        name_en: "Forest",
        dark_top_rgb: 0x0c1f17,
        dark_bottom_rgb: 0x153326,
        light_top_rgb: 0xdcfce7,
        light_bottom_rgb: 0xf0fdf4,
    },
    WallpaperPreset {
        id: "sunset",
        name_vi: "Hoàng hôn",
        name_en: "Sunset",
        dark_top_rgb: 0x2b1224,
        dark_bottom_rgb: 0x3d1c2e,
        light_top_rgb: 0xffe4e6,
        light_bottom_rgb: 0xfff1f2,
    },
    WallpaperPreset {
        id: "lavender",
        name_vi: "Oải hương",
        name_en: "Lavender",
        dark_top_rgb: 0x1c1635,
        dark_bottom_rgb: 0x2b214d,
        light_top_rgb: 0xede9fe,
        light_bottom_rgb: 0xf5f3ff,
    },
    WallpaperPreset {
        id: "graphite",
        name_vi: "Than chì",
        name_en: "Graphite",
        dark_top_rgb: 0x121216,
        dark_bottom_rgb: 0x1f1f26,
        light_top_rgb: 0xe5e7eb,
        light_bottom_rgb: 0xf3f4f6,
    },
];

/// Resolve `(top, bottom)` gradient colors for a built-in wallpaper preset ID.
pub fn wallpaper_preset_stops(id: &str, is_dark: bool) -> Option<(Hsla, Hsla)> {
    let clean = id.trim().to_ascii_lowercase();
    let preset = WALLPAPER_PRESETS.iter().find(|p| p.id == clean)?;
    if is_dark {
        Some((hex(preset.dark_top_rgb), hex(preset.dark_bottom_rgb)))
    } else {
        Some((hex(preset.light_top_rgb), hex(preset.light_bottom_rgb)))
    }
}

/// Build an Apple HIG-calibrated palette with default standard contrast and 100% UI scale.
pub fn palette_for(is_dark: bool, accent_hex: &str, translucent: bool) -> Palette {
    palette_for_theme_options(is_dark, false, accent_hex, translucent, false, 100)
}

/// Default Apple Graphite Dark palette.
pub fn dark_palette() -> Palette {
    palette_for(true, "", true)
}

/// Pure-black OLED dark palette (`bg = #000000`, subtle `#0A0A0C` / `#121216` surfaces).
pub fn oled_palette() -> Palette {
    palette_for_theme_options(true, true, "", true, false, 100)
}

/// Default Apple Pure Alabaster Light palette.
pub fn light_palette() -> Palette {
    palette_for(false, "", true)
}

/// Return the resolved palette from [`SettingsStore`] (honors `"system"` OS appearance,
/// `"oled"` pure-black mode, custom `accent_color`, `window_translucency`, `high_contrast`,
/// `reduce_motion`, and `ui_scale_pct`).
pub fn palette_of(settings: &SettingsStore) -> Palette {
    let is_dark = settings.is_dark_effective();
    let is_oled = is_dark && settings.is_oled();
    let mut p = palette_for_theme_options(
        is_dark,
        is_oled,
        &settings.shell_settings.accent_color,
        settings.shell_settings.window_translucency,
        settings.shell_settings.high_contrast,
        settings.shell_settings.ui_scale_pct,
    );
    p.reduce_motion = settings.shell_settings.reduce_motion;
    p
}

/// Convenience helper: read the live resolved [`Palette`] from `AppRegistry`'s `SettingsStore`,
/// also honoring the OS-level `cx.reduce_motion()` accessibility setting.
pub fn palette_from_app(cx: &App) -> Palette {
    let os_reduce = cx.reduce_motion();
    let mut p = if let Some(reg) = cx.try_global::<AppRegistry>() {
        let s = reg.settings.read(cx);
        palette_of(s)
    } else {
        dark_palette()
    };
    p.reduce_motion = p.reduce_motion || os_reduce;
    p
}

/// Message font size (px) corresponding to `shell_settings.font_size` (`"sm"` | `"md"` | `"lg"`).
#[inline]
pub fn msg_font_px(size: &str) -> f32 {
    match size.trim().to_ascii_lowercase().as_str() {
        "sm" | "small" => 13.0,
        "lg" | "large" => 16.0,
        _ => 14.0,
    }
}

/// Preferred UI font family per OS when no custom font is selected:
/// - macOS: native SF Pro (`.SystemUIFont`)
/// - Windows & Linux: embedded `Inter` v4.1 (SIL OFL 1.1) for 1:1 Apple-grade typography
#[inline]
pub const fn platform_ui_font_family() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        ".SystemUIFont"
    }
    #[cfg(not(target_os = "macos"))]
    {
        zaly_assets::fonts::INTER_FAMILY
    }
}

fn hsla_to_rgb24(c: Hsla) -> u32 {
    let rgba: gpui::Rgba = c.into();
    f32_to_rgb(rgba.r, rgba.g, rgba.b)
}

/// Compute a WCAG-contrasting text selection highlight color that stays visibly distinct from both
/// outbound bubble fills (`pal.mine`) and inbound bubble fills (`pal.surface2`) while preserving
/// legible text contrast for `pal.mine_ink` and `pal.text`.
pub fn compute_selection_color(pal: Palette) -> Hsla {
    let mine_rgb = hsla_to_rgb24(pal.mine);
    let mine_ink_rgb = hsla_to_rgb24(pal.mine_ink);
    let surf_rgb = hsla_to_rgb24(pal.surface2);
    let text_rgb = hsla_to_rgb24(pal.text);

    let default_alpha = if pal.is_dark { 0.34 } else { 0.24 };
    let eval_candidate = |rgb: u32, alpha: f32| -> Option<(f32, f32)> {
        let comp_mine = composite_rgb(rgb, alpha, mine_rgb);
        let comp_surf = composite_rgb(rgb, alpha, surf_rgb);
        let mine_sep = wcag_contrast_ratio(comp_mine, mine_rgb);
        let surf_sep = wcag_contrast_ratio(comp_surf, surf_rgb);
        let mine_ink_ok = wcag_contrast_ratio(mine_ink_rgb, comp_mine) >= 3.0;
        let surf_text_ok = wcag_contrast_ratio(text_rgb, comp_surf) >= 3.2;
        if mine_ink_ok && surf_text_ok {
            Some((mine_sep, surf_sep))
        } else {
            None
        }
    };

    if let Some((m_sep, s_sep)) = eval_candidate(pal.accent_fg_rgb, default_alpha)
        && m_sep >= 1.65
        && s_sep >= 1.45
    {
        return hexa(pal.accent_fg_rgb, default_alpha);
    }

    let (hue, _, _) = rgb_to_hsv(pal.accent_rgb);
    let comp_hue = hsv_to_rgb((hue + 180.0).rem_euclid(360.0), 0.85, 0.90);
    let split_a = hsv_to_rgb((hue + 150.0).rem_euclid(360.0), 0.82, 0.88);
    let split_b = hsv_to_rgb((hue + 210.0).rem_euclid(360.0), 0.82, 0.88);

    let candidates = [
        comp_hue, split_a, split_b, 0xffb340, 0xf59e0b, 0xeab308, 0x38bdf8, 0x22d3ee, 0x4ade80,
        0xf472b6, 0xffffff, 0x111113,
    ];
    let alphas = [0.28f32, 0.34, 0.40, 0.46, 0.52, 0.56];

    let mut best: Option<(f32, u32, f32)> = None;
    for &cand_rgb in &candidates {
        for &alpha in &alphas {
            if let Some((m_sep, s_sep)) = eval_candidate(cand_rgb, alpha) {
                let min_sep = m_sep.min(s_sep);
                let is_better = best.is_none_or(|(best_sep, _, _)| min_sep > best_sep);
                if is_better {
                    best = Some((min_sep, cand_rgb, alpha));
                }
            }
        }
    }

    if let Some((_, rgb, alpha)) = best {
        hexa(rgb, alpha)
    } else if pal.is_dark {
        hexa(0xffffff, 0.28)
    } else {
        hexa(0x111113, 0.28)
    }
}

/// Sync `gpui_component::Theme` light/dark mode, custom accent color, concentric radii,
/// overlay scrollbars, and cross-platform UI font family with `SettingsStore`.
pub fn sync_gpui_component_theme_from_settings(
    settings: &SettingsStore,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    let pal = palette_of(settings);
    let custom_font = settings.shell_settings.ui_font_family.as_deref();
    sync_gpui_component_theme_with_palette(pal, custom_font, window, cx);
}

/// Sync `gpui_component::Theme` directly from a theme name string (e.g. during early bootstrap
/// before a window exists; resolves `"system"` cleanly once `RootShell` attaches a window).
pub fn sync_gpui_component_theme(theme: &str, window: Option<&mut Window>, cx: &mut App) {
    let (pal, custom_font) = if let Some(reg) = cx.try_global::<AppRegistry>() {
        let s = reg.settings.read(cx);
        let is_dark = resolve_is_dark(theme, s.system_is_dark);
        let is_oled = is_dark && theme.trim().eq_ignore_ascii_case("oled");
        let p = palette_for_theme_options(
            is_dark,
            is_oled,
            &s.shell_settings.accent_color,
            s.shell_settings.window_translucency,
            s.shell_settings.high_contrast,
            s.shell_settings.ui_scale_pct,
        );
        (p, s.shell_settings.ui_font_family.clone())
    } else {
        let fallback = if is_light_theme(theme) {
            light_palette()
        } else if theme.trim().eq_ignore_ascii_case("oled") {
            oled_palette()
        } else {
            dark_palette()
        };
        (fallback, None)
    };
    sync_gpui_component_theme_with_palette(pal, custom_font.as_deref(), window, cx);
}

fn sync_gpui_component_theme_with_palette(
    pal: Palette,
    ui_font_family: Option<&str>,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    let target = if pal.is_dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    let ring = if pal.is_dark {
        pal.accent_fg
    } else {
        pal.accent
    };
    let selection = compute_selection_color(pal);
    let needs_change = cx
        .try_global::<Theme>()
        .map(|t| t.mode != target)
        .unwrap_or(true);
    if needs_change {
        Theme::change(target, window, cx);
    }
    if cx.has_global::<Theme>() {
        let th = Theme::global_mut(cx);
        if needs_change
            || th.colors.primary != pal.accent
            || th.colors.ring != ring
            || th.colors.background != pal.chat_bg
            || th.colors.selection != selection
        {
            let c = &mut th.colors;
            c.background = pal.chat_bg;
            c.foreground = pal.text;
            c.muted = pal.surface2;
            c.muted_foreground = pal.muted;
            c.popover = pal.popover_bg;
            c.popover_foreground = pal.text;
            c.border = pal.border;
            c.input = pal.border_strong;
            c.primary = pal.accent;
            c.primary_hover = pal.accent2;
            c.primary_active = pal.accent2;
            c.primary_foreground = pal.accent_ink;
            c.secondary = pal.surface2;
            c.secondary_hover = pal.surface3;
            c.secondary_active = pal.surface3;
            c.secondary_foreground = pal.text;
            c.accent = pal.accent_soft;
            c.accent_foreground = pal.text;
            c.ring = ring;
            c.caret = ring;
            c.selection = selection;
            c.link = pal.accent_fg;
            c.link_hover = pal.accent2;
            c.link_active = pal.accent;
            c.danger = pal.danger;
            c.danger_hover = pal.danger;
            c.danger_active = pal.danger;
            c.danger_foreground = pal.white();
            c.success = pal.green;
            c.switch = pal.surface3;
            c.progress_bar = pal.accent;
            c.slider_bar = pal.accent;
            c.blue = pal.accent;
            c.blue_light = pal.accent_fg;
        }
        th.radius = px(Radius::SM);
        th.radius_lg = px(Radius::PANEL);
        th.window_radius = px(Radius::LG);
        th.scrollbar_mode = ScrollbarMode::Scrolling;
        th.focus_ring = true;

        let desired: &str = ui_font_family
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| platform_ui_font_family());
        if th.font_family.as_ref() != desired {
            th.font_family = desired.to_string().into();
        }
    }
    if let Some(reg) = cx.try_global::<AppRegistry>() {
        let caption_rgb = hsla_to_rgb24(pal.bg);
        let text_rgb = hsla_to_rgb24(pal.text);
        reg.sync_native_window_theme(pal.is_dark, caption_rgb, text_rgb);
    }
}
