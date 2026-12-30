//! Apple macOS 26–27 Minimalist design tokens for Zaly.
//!
//! Single source of truth for concentric corner radii, integer typography scale,
//! 4pt spacing rhythm, cross-platform layout metrics, 120Hz motion durations,
//! multi-stage GPU elevation shadows (with `inset` specular rim lighting),
//! and Apple System Accent Color presets with HSV color math.

use std::time::Duration;

use gpui::{BoxShadow, Hsla, Pixels, point, px};

use crate::design::theme::hexa;

/// 4pt optical spacing rhythm shared across all views and primitives.
pub struct Spacing;

impl Spacing {
    pub const XXS: f32 = 2.0;
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 20.0;
    pub const XXL: f32 = 24.0;
}

/// Concentric corner radius scale (`R_inner = max(6, R_outer - padding)`).
pub struct Radius;

impl Radius {
    /// Sharp zero-radius edge (e.g. window-edge docked pills).
    pub const NONE: f32 = 0.0;
    /// Micro radius for 2–5px progress bars, equalizer bars, and preview strokes.
    pub const XXS: f32 = 2.0;
    /// Extra-small radius for tiny chips, indicator badges, and compact thumbnails.
    pub const XS: f32 = 4.0;
    /// Menu items inside a 14px popover (`14 - 6 = 8`, tightened to `6` for NSMenu density).
    pub const MENU_ITEM: f32 = 6.0;
    /// Standard interactive controls: buttons, inputs, checkboxes, small chips.
    pub const SM: f32 = 8.0;
    /// Sidebar rows, compact cards, segmented track items.
    pub const MD: f32 = 10.0;
    /// Grouped settings sections, window outer corners, media cards.
    pub const LG: f32 = 12.0;
    /// Primary floating panes (sidebar, chat stage, inspector), popovers, composer.
    pub const PANEL: f32 = 14.0;
    /// Modal dialogs, sheets, and document previews.
    pub const SHEET: f32 = 16.0;
    /// Message bubbles (`16px` outer, `6px` grouped inner corner).
    pub const BUBBLE: f32 = 16.0;
    pub const BUBBLE_GROUPED: f32 = 6.0;
    /// Standalone hero cards (Login, Lock Screen, Incoming Call).
    pub const CARD: f32 = 20.0;
}

/// Integer-only Apple macOS HIG typography scale (zero `.5px` sizes for crisp
/// ClearType/DirectWrite hinting on Windows 100%/125% displays and Retina macOS).
pub struct TypeScale;

impl TypeScale {
    pub const DISPLAY: f32 = 24.0;
    pub const TITLE1: f32 = 18.0;
    pub const TITLE2: f32 = 15.0;
    pub const HEADLINE: f32 = 13.0;
    pub const BODY: f32 = 13.0;
    pub const CALLOUT: f32 = 12.0;
    pub const CAPTION: f32 = 11.0;
    pub const MICRO: f32 = 10.0;

    /// Scale a base macOS type size by `scale_pct` (`80..=200`), rounded to an integer
    /// pixel value and floored at the Apple macOS minimum (`10px`).
    #[inline]
    pub fn scaled(base: f32, scale_pct: u16) -> f32 {
        let clamped = scale_pct.clamp(80, 200) as f32 / 100.0;
        (base * clamped).round().max(Self::MICRO)
    }
}

/// Unified cross-platform structural layout dimensions.
pub struct Layout;

impl Layout {
    /// Unified top chrome & header horizon shared across Rail, Sidebar, Chat, and Inspector.
    pub const HEADER_H: f32 = 48.0;
    /// Compact vertical navigation rail width.
    pub const RAIL_W: f32 = 56.0;
    /// Default conversation sidebar width.
    pub const SIDEBAR_W: f32 = 304.0;
    /// Compact breakpoint sidebar minimum width.
    pub const SIDEBAR_COMPACT_W: f32 = 272.0;
    /// Right inspector panel width.
    pub const INSPECTOR_W: f32 = 304.0;
    /// Outer padding around floating content stage.
    pub const SHELL_PAD: f32 = 8.0;
    /// Gap between adjacent panes.
    pub const SHELL_GAP: f32 = 8.0;
    /// Standard thread row height in sidebar list (base 100% zoom).
    pub const THREAD_ROW_H: f32 = 64.0;
    /// Scaled sidebar thread row height adapting cleanly to App Zoom (`80%..=200%`).
    #[inline]
    pub fn thread_row_h(scale_pct: u16) -> f32 {
        let factor = scale_pct.clamp(80, 200) as f32 / 100.0;
        (Self::THREAD_ROW_H * factor).round().max(56.0)
    }
    /// Safe-area inset reserved for macOS traffic lights when not fullscreen.
    pub const MAC_TRAFFIC_LIGHT_SAFE_W: f32 = 76.0;
    /// Traffic light `(x, y)` center-aligned cleanly inside the `48px` header horizon.
    pub const MAC_TRAFFIC_LIGHT_X: f32 = 16.0;
    pub const MAC_TRAFFIC_LIGHT_Y: f32 = 17.0;
    /// Width of each Windows/Linux integrated caption button (`─ □ ×`).
    pub const WIN_CAPTION_BTN_W: f32 = 42.0;
    /// Height of integrated Windows/Linux caption buttons.
    pub const WIN_CAPTION_BTN_H: f32 = 36.0;
}

/// 120Hz-safe restrained motion durations (never animate static navigation chrome).
pub struct Motion;

impl Motion {
    pub const FAST: Duration = Duration::from_millis(120);
    pub const STANDARD: Duration = Duration::from_millis(160);
    pub const SHEET: Duration = Duration::from_millis(180);
}

/// GPU multi-stage elevation shadows with Liquid Glass `inset` specular top rim lighting.
pub struct Elevation;

impl Elevation {
    /// Top-edge specular rim highlight (`inset 0 0.5px 0`) for Apple glass/aluminum surfaces.
    pub fn specular_rim(is_dark: bool) -> BoxShadow {
        BoxShadow {
            color: if is_dark {
                hexa(0xffffff, 0.11)
            } else {
                hexa(0xffffff, 0.82)
            },
            offset: point(px(0.0), px(0.5)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        }
    }

    /// Subtle elevation for floating main content panes (Chat stage, Inspector).
    pub fn floating_panel(is_dark: bool) -> Vec<BoxShadow> {
        if is_dark {
            vec![
                Self::specular_rim(true),
                BoxShadow {
                    color: hexa(0x000000, 0.28),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(10.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        } else {
            vec![
                Self::specular_rim(false),
                BoxShadow {
                    color: hexa(0x000000, 0.05),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: hexa(0x000000, 0.04),
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(18.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }

    /// Crisp two-layer elevation for buttons, segmented thumb, and interactive pills.
    pub fn control(is_dark: bool) -> Vec<BoxShadow> {
        if is_dark {
            vec![
                Self::specular_rim(true),
                BoxShadow {
                    color: hexa(0x000000, 0.24),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        } else {
            vec![
                BoxShadow {
                    color: hexa(0x000000, 0.08),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: hexa(0x000000, 0.04),
                    offset: point(px(0.0), px(0.5)),
                    blur_radius: px(0.5),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }

    /// Elevated macOS NSMenu / Popover shadow with inner top-edge glass highlight.
    pub fn popover(is_dark: bool) -> Vec<BoxShadow> {
        vec![
            Self::specular_rim(is_dark),
            BoxShadow {
                color: hexa(0x000000, if is_dark { 0.48 } else { 0.14 }),
                offset: point(px(0.0), px(10.0)),
                blur_radius: px(28.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: hexa(0x000000, if is_dark { 0.24 } else { 0.07 }),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Deep sheet / modal elevation for dialogs, settings, and auth hero cards.
    pub fn sheet(is_dark: bool) -> Vec<BoxShadow> {
        vec![
            Self::specular_rim(is_dark),
            BoxShadow {
                color: hexa(0x000000, if is_dark { 0.56 } else { 0.18 }),
                offset: point(px(0.0), px(18.0)),
                blur_radius: px(46.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: hexa(0x000000, if is_dark { 0.28 } else { 0.08 }),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(10.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Soft keyboard focus ring halo matching Apple macOS focus indicators.
    pub fn focus_halo(ring: Hsla) -> Vec<BoxShadow> {
        Self::ring(ring, 3.0)
    }

    /// Solid zero-offset focus/status ring with explicit spread radius.
    pub fn ring(color: Hsla, spread_px: f32) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color,
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(0.0),
            spread_radius: px(spread_px),
            inset: false,
        }]
    }

    /// Zero-offset ambient status or jump-highlight glow.
    pub fn glow(color: Hsla, blur_px: f32, spread_px: f32) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color,
            offset: point(px(0.0), px(0.0)),
            blur_radius: px(blur_px),
            spread_radius: px(spread_px),
            inset: false,
        }]
    }

    /// Vertical drop-shadow glow (used on action buttons, badges, and toggle thumbs).
    pub fn drop_glow(color: Hsla, y_offset_px: f32, blur_px: f32) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color,
            offset: point(px(0.0), px(y_offset_px)),
            blur_radius: px(blur_px),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// Compact floating pill elevation (typing indicator, compact badge overlays).
    pub fn floating_pill(is_dark: bool) -> Vec<BoxShadow> {
        Self::drop_glow(hexa(0x000000, if is_dark { 0.34 } else { 0.12 }), 4.0, 14.0)
    }

    /// Floating search / suggestion bar elevation.
    pub fn floating_bar(is_dark: bool) -> Vec<BoxShadow> {
        Self::drop_glow(hexa(0x000000, if is_dark { 0.44 } else { 0.14 }), 6.0, 22.0)
    }

    /// Lightweight floating context menu elevation.
    pub fn floating_menu(is_dark: bool) -> Vec<BoxShadow> {
        Self::drop_glow(hexa(0x000000, if is_dark { 0.48 } else { 0.16 }), 8.0, 24.0)
    }

    /// Compact-mode side drawer edge shadow (`left = true` casts right, `false` casts left).
    pub fn side_drawer(is_dark: bool, casts_right: bool) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: hexa(0x000000, if is_dark { 0.52 } else { 0.18 }),
            offset: point(px(if casts_right { 10.0 } else { -10.0 }), px(0.0)),
            blur_radius: px(28.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// Window-edge active call pill shadow combining directional depth and accent rim glow.
    pub fn call_edge_pill(expanded: bool, depth_col: Hsla, glow_col: Hsla) -> Vec<BoxShadow> {
        vec![
            BoxShadow {
                color: depth_col,
                offset: point(px(-8.0), px(10.0)),
                blur_radius: px(if expanded { 34.0 } else { 26.0 }),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: glow_col,
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(18.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Subtle inner recessed track shadow for inactive toggle switches.
    pub fn inset_track(is_dark: bool) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: hexa(0x000000, if is_dark { 0.26 } else { 0.08 }),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(2.0),
            spread_radius: px(0.0),
            inset: true,
        }]
    }
}

/// Built-in Apple macOS System Settings Accent Color preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccentPreset {
    pub id: &'static str,
    pub name_vi: &'static str,
    pub name_en: &'static str,
    /// Hex string stored in `ShellSettings.accent_color` (`""` = default Apple System Blue).
    pub setting_value: &'static str,
    /// Representative 24-bit RGB swatch color.
    pub swatch_rgb: u32,
}

/// 7 official Apple macOS Accent Color presets (System Blue default + 6 vibrant/graphite accents).
pub const ACCENT_PRESETS: &[AccentPreset] = &[
    AccentPreset {
        id: "blue",
        name_vi: "Xanh dương",
        name_en: "Blue",
        setting_value: "",
        swatch_rgb: 0x007aff,
    },
    AccentPreset {
        id: "purple",
        name_vi: "Tím",
        name_en: "Purple",
        setting_value: "#af52de",
        swatch_rgb: 0xaf52de,
    },
    AccentPreset {
        id: "pink",
        name_vi: "Hồng",
        name_en: "Pink",
        setting_value: "#ff2d55",
        swatch_rgb: 0xff2d55,
    },
    AccentPreset {
        id: "red",
        name_vi: "Đỏ",
        name_en: "Red",
        setting_value: "#ff3b30",
        swatch_rgb: 0xff3b30,
    },
    AccentPreset {
        id: "orange",
        name_vi: "Cam",
        name_en: "Orange",
        setting_value: "#ff9500",
        swatch_rgb: 0xff9500,
    },
    AccentPreset {
        id: "green",
        name_vi: "Xanh lá",
        name_en: "Green",
        setting_value: "#34c759",
        swatch_rgb: 0x34c759,
    },
    AccentPreset {
        id: "graphite",
        name_vi: "Than chì",
        name_en: "Graphite",
        setting_value: "#8e8e93",
        swatch_rgb: 0x8e8e93,
    },
];

/// Parse a `#RRGGBB` or `RRGGBB` hex string into a 24-bit RGB integer.
pub fn parse_hex_rgb(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

/// Format a 24-bit RGB integer as lowercase `#rrggbb`.
pub fn format_hex_rgb(rgb: u32) -> String {
    format!("#{:06x}", rgb & 0x00ff_ffff)
}

/// Split 24-bit RGB into normalized `(r, g, b)` channels in `0.0..=1.0`.
#[inline]
pub fn rgb_to_f32(rgb: u32) -> (f32, f32, f32) {
    (
        ((rgb >> 16) & 0xff) as f32 / 255.0,
        ((rgb >> 8) & 0xff) as f32 / 255.0,
        (rgb & 0xff) as f32 / 255.0,
    )
}

/// Pack normalized `(r, g, b)` channels in `0.0..=1.0` into a 24-bit RGB integer.
#[inline]
pub fn f32_to_rgb(r: f32, g: f32, b: f32) -> u32 {
    let rb = (r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let gb = (g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let bb = (b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (rb << 16) | (gb << 8) | bb
}

/// Convert HSV (`h` in `0..=360`, `s` in `0..=1`, `v` in `0..=1`) to 24-bit RGB.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    f32_to_rgb(r1 + m, g1 + m, b1 + m)
}

/// Convert 24-bit RGB to HSV (`h` in `0..360`, `s` in `0..=1`, `v` in `0..=1`).
pub fn rgb_to_hsv(rgb: u32) -> (f32, f32, f32) {
    let (r, g, b) = rgb_to_f32(rgb);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let h = if delta < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / delta).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / delta) + 2.0)
    } else {
        60.0 * (((r - g) / delta) + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { delta / max };
    (h.rem_euclid(360.0), s, max)
}

/// Adjust brightness of a 24-bit RGB color by a multiplier (`>1.0` lighter, `<1.0` darker).
pub fn shift_rgb_value(rgb: u32, factor: f32) -> u32 {
    let (h, s, v) = rgb_to_hsv(rgb);
    if factor > 1.0 {
        let next_v = (v * factor).clamp(0.0, 1.0);
        let next_s = (s * (1.0 - (factor - 1.0) * 0.25)).clamp(0.0, 1.0);
        hsv_to_rgb(h, next_s, next_v)
    } else {
        hsv_to_rgb(h, s, (v * factor).clamp(0.0, 1.0))
    }
}

/// WCAG relative luminance of a 24-bit sRGB color (`0.0..=1.0`).
pub fn relative_luminance(rgb: u32) -> f32 {
    fn linearize(c: f32) -> f32 {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }
    let (r, g, b) = rgb_to_f32(rgb);
    0.2126 * linearize(r) + 0.7152 * linearize(g) + 0.0722 * linearize(b)
}

/// WCAG 2.x contrast ratio (`1.0..=21.0`) between two opaque 24-bit sRGB colors.
pub fn wcag_contrast_ratio(fg_rgb: u32, bg_rgb: u32) -> f32 {
    let l1 = relative_luminance(fg_rgb);
    let l2 = relative_luminance(bg_rgb);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// Composite a translucent 24-bit sRGB foreground (`alpha` in `0..=1`) over an opaque 24-bit
/// background and return the resulting opaque RGB color.
pub fn composite_rgb(fg_rgb: u32, alpha: f32, bg_rgb: u32) -> u32 {
    let a = alpha.clamp(0.0, 1.0);
    let (fr, fg, fb) = rgb_to_f32(fg_rgb);
    let (br, bg, bb) = rgb_to_f32(bg_rgb);
    f32_to_rgb(
        a * fr + (1.0 - a) * br,
        a * fg + (1.0 - a) * bg,
        a * fb + (1.0 - a) * bb,
    )
}

/// Return high-contrast foreground ink (`0xffffff` or `0x111113`) for any accent fill by comparing
/// exact WCAG 2.x contrast ratios instead of a fixed luminance heuristic.
pub fn contrasting_ink_rgb(bg_rgb: u32) -> u32 {
    let white_ratio = wcag_contrast_ratio(0xffffff, bg_rgb);
    let dark_ratio = wcag_contrast_ratio(0x111113, bg_rgb);
    if dark_ratio > white_ratio {
        0x111113
    } else {
        0xffffff
    }
}

/// Calibrate a fill color (primary button / outbound bubble) so its best foreground ink
/// (`#FFFFFF` or `#111113`) meets at least `min_ratio` (e.g., `4.55` for WCAG AA `4.5:1`).
pub fn calibrate_fill_for_contrast(bg_rgb: u32, min_ratio: f32) -> (u32, u32) {
    let initial_ink = contrasting_ink_rgb(bg_rgb);
    if wcag_contrast_ratio(initial_ink, bg_rgb) >= min_ratio {
        return (bg_rgb, initial_ink);
    }
    let (h, s, v) = rgb_to_hsv(bg_rgb);
    // Prefer white ink for medium/dark fills by darkening V; lighten bright fills for dark ink.
    let try_darken = |mut cur_v: f32| -> Option<(u32, u32)> {
        for _ in 0..28 {
            cur_v = (cur_v - 0.03).max(0.0);
            let cand = hsv_to_rgb(h, s, cur_v);
            if wcag_contrast_ratio(0xffffff, cand) >= min_ratio {
                return Some((cand, 0xffffff));
            }
        }
        None
    };
    let try_lighten = |mut cur_v: f32, mut cur_s: f32| -> Option<(u32, u32)> {
        for _ in 0..28 {
            cur_v = (cur_v + 0.03).min(1.0);
            if cur_v >= 0.99 {
                cur_s = (cur_s - 0.04).max(0.0);
            }
            let cand = hsv_to_rgb(h, cur_s, cur_v);
            if wcag_contrast_ratio(0x111113, cand) >= min_ratio {
                return Some((cand, 0x111113));
            }
        }
        None
    };

    if initial_ink == 0xffffff {
        try_darken(v)
            .or_else(|| try_lighten(v, s))
            .unwrap_or((0x0066cc, 0xffffff))
    } else {
        try_lighten(v, s)
            .or_else(|| try_darken(v))
            .unwrap_or((0x0066cc, 0xffffff))
    }
}

/// Calibrate an accent foreground color (link / active icon) so it achieves at least `min_ratio`
/// against `bg_rgb` while preserving hue.
pub fn calibrate_fg_for_contrast(fg_rgb: u32, bg_rgb: u32, is_dark: bool, min_ratio: f32) -> u32 {
    if wcag_contrast_ratio(fg_rgb, bg_rgb) >= min_ratio {
        return fg_rgb;
    }
    let (h, mut s, mut v) = rgb_to_hsv(fg_rgb);
    for _ in 0..32 {
        if is_dark {
            if v < 0.98 {
                v = (v + 0.04).min(1.0);
            } else {
                s = (s - 0.05).max(0.0);
            }
        } else {
            v = (v - 0.04).max(0.0);
        }
        let cand = hsv_to_rgb(h, s, v);
        if wcag_contrast_ratio(cand, bg_rgb) >= min_ratio {
            return cand;
        }
    }
    if is_dark { 0x70b5ff } else { 0x005bbf }
}

/// Helper to convert a pixel constant cleanly into `gpui::Pixels`.
#[inline]
pub fn p(v: f32) -> Pixels {
    px(v)
}

pub use super::theme::{
    CallActionGradients, EcardColors, ThemePreviewColors, avatar_fallback_colors,
    avatar_group_badge_colors, avatar_light_border, bank_card_colors, call_action_gradients,
    celebration_accent_color, celebration_gradient_stops, file_ext_badge_color, traffic_light_dots,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_rgb_roundtrip_is_accurate() {
        for &rgb in &[0x007aff, 0xaf52de, 0xff2d55, 0xff9500, 0x34c759, 0x8e8e93] {
            let (h, s, v) = rgb_to_hsv(rgb);
            let back = hsv_to_rgb(h, s, v);
            let (r1, g1, b1) = rgb_to_f32(rgb);
            let (r2, g2, b2) = rgb_to_f32(back);
            assert!((r1 - r2).abs() <= 0.01);
            assert!((g1 - g2).abs() <= 0.01);
            assert!((b1 - b2).abs() <= 0.01);
        }
    }

    #[test]
    fn hex_parsing_and_contrast_ink_work() {
        assert_eq!(parse_hex_rgb("#007AFF"), Some(0x007aff));
        assert_eq!(parse_hex_rgb("af52de"), Some(0xaf52de));
        assert_eq!(parse_hex_rgb(""), None);
        assert_eq!(parse_hex_rgb("#xyz"), None);
        assert_eq!(contrasting_ink_rgb(0x0066cc), 0xffffff);
        assert_eq!(contrasting_ink_rgb(0xffd60a), 0x111113);
        assert_eq!(contrasting_ink_rgb(0xff9500), 0x111113);
        assert_eq!(TypeScale::scaled(TypeScale::BODY, 100), 13.0);
        assert_eq!(TypeScale::scaled(TypeScale::BODY, 150), 20.0);
        assert_eq!(TypeScale::scaled(TypeScale::MICRO, 100), 10.0);
    }

    #[test]
    fn presets_and_custom_colors_meet_wcag_aa_contrast() {
        assert_eq!(ACCENT_PRESETS.len(), 7);
        assert_eq!(ACCENT_PRESETS[0].setting_value, "");
        for preset in ACCENT_PRESETS {
            let (fill, ink) = calibrate_fill_for_contrast(preset.swatch_rgb, 4.55);
            let ratio = wcag_contrast_ratio(ink, fill);
            assert!(
                ratio >= 4.5,
                "preset {} calibrated fill #{fill:06x} with ink #{ink:06x} has ratio {ratio:.2}",
                preset.id
            );
        }
        for &sample in &[
            0x007aff, 0xff9500, 0x34c759, 0x8e8e93, 0xffd60a, 0x123456, 0xeeeeee, 0x55aa55,
        ] {
            let (fill, ink) = calibrate_fill_for_contrast(sample, 4.55);
            let ratio = wcag_contrast_ratio(ink, fill);
            assert!(
                ratio >= 4.5,
                "sample #{sample:06x} -> #{fill:06x} / #{ink:06x} failed WCAG AA ({ratio:.2})"
            );
        }
    }
}
