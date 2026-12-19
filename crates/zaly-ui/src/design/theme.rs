//! Apple macOS 26–27 Minimalist theme engine and semantic palettes for Zaly (GPUI).
//!
//! Provides calibrated **Graphite Dark** and **Pure Alabaster Light** surfaces with
//! optional native translucency (`NSVisualEffectView` / Windows 11 `MicaAltBackdrop` /
//! Wayland blur), live OS `"system"` appearance synchronization, dynamic custom accent
//! colors (7 macOS presets + 2D HSV custom color), Apple Messages Vibrant Blue outbound
//! bubbles, and dedicated cinema/call stage semantics (zero hardcoded hex across views).

use gpui::{Hsla, WindowAppearance, px};

use crate::design::tokens::{
    TypeScale, calibrate_fg_for_contrast, calibrate_fill_for_contrast, parse_hex_rgb,
    shift_rgb_value,
};

#[path = "theme_sync.rs"]
mod sync;
pub use sync::{
    WALLPAPER_PRESETS, WallpaperPreset, compute_selection_color, dark_palette, light_palette,
    msg_font_px, oled_palette, palette, palette_for, palette_from_app, palette_of,
    platform_ui_font_family, sync_gpui_component_theme, sync_gpui_component_theme_from_settings,
    wallpaper_preset_stops,
};

/// Convert a dynamic 24-bit RGB value (from protocol data, tag DB, or color picker) into `Hsla`.
#[inline]
pub fn color_from_rgb(v: u32) -> Hsla {
    hex(v)
}

/// Convert a 24-bit RGB hex color (e.g., `0x161618`) to `gpui::Hsla` (alpha = 1.0).
#[inline]
pub fn hex(v: u32) -> Hsla {
    gpui::rgb(v).into()
}

/// Convert a 24-bit RGB hex color with opacity `a` (`0.0..=1.0`) to `gpui::Hsla`.
#[inline]
pub fn hexa(v: u32, a: f32) -> Hsla {
    let mut c = gpui::rgb(v);
    c.a = a.clamp(0.0, 1.0);
    c.into()
}

/// Determine whether a GPUI [`WindowAppearance`] represents dark mode.
#[inline]
pub fn window_appearance_is_dark(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

/// Global Zaly semantic color palette (Apple macOS Graphite Dark / Alabaster Light,
/// WCAG 2.x AA calibrated across default and Increased Contrast modes).
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub is_dark: bool,
    pub translucent: bool,
    pub high_contrast: bool,
    pub reduce_motion: bool,
    pub in_mine_bubble: bool,
    pub ui_scale_pct: u16,
    pub accent_rgb: u32,
    pub accent_fg_rgb: u32,

    // Window & structural chrome surfaces
    pub bg: Hsla,
    pub bg_solid: Hsla,
    pub bg2: Hsla,
    pub rail: Hsla,
    pub rail_fg: Hsla,
    pub rail_hover: Hsla,
    pub rail_active: Hsla,
    pub panel2: Hsla,
    pub chat_bg: Hsla,
    pub surface: Hsla,
    pub surface2: Hsla,
    pub surface3: Hsla,
    pub glass: Hsla,
    pub popover_bg: Hsla,
    pub border: Hsla,
    pub line_soft: Hsla,
    pub border_strong: Hsla,
    pub specular_top: Hsla,
    pub pinned_bg: Hsla,
    pub composer_bg: Hsla,
    pub hover_subtle: Hsla,
    pub active_subtle: Hsla,

    // Typography inks
    pub text: Hsla,
    pub text2: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,

    // Dynamic accent & outbound message bubbles (Apple Messages Vibrant Blue by default)
    pub accent: Hsla,
    pub accent2: Hsla,
    pub accent_fg: Hsla,
    pub accent_soft: Hsla,
    pub accent_ink: Hsla,
    pub badge: Hsla,
    pub green: Hsla,
    pub mine: Hsla,
    pub mine_ink: Hsla,
    pub mine_muted: Hsla,
    pub mine_border: Hsla,

    // Semantic statuses & accents (solid fill + AA-calibrated text foregrounds)
    pub danger: Hsla,
    pub danger_fg: Hsla,
    pub star: Hsla,
    pub amber: Hsla,
    pub amber_fg: Hsla,
    pub purple: Hsla,
    pub pink: Hsla,
    pub teal: Hsla,
    pub teal_fg: Hsla,
    pub green_fg: Hsla,
    pub overlay: Hsla,

    // Cinema / Lightbox / Active Call dark stage semantics (unified across Dark & Light)
    pub stage_bg: Hsla,
    pub stage_surface: Hsla,
    pub stage_surface_hover: Hsla,
    pub stage_glass: Hsla,
    pub stage_border: Hsla,
    pub stage_text: Hsla,
    pub stage_muted: Hsla,
    pub stage_danger: Hsla,
    pub stage_success: Hsla,
}

impl Palette {
    /// Scale a base macOS font size by `self.ui_scale_pct` (rounded integer px, `>= 10px`).
    #[inline]
    pub fn fs(&self, base: f32) -> gpui::Pixels {
        px(TypeScale::scaled(base, self.ui_scale_pct))
    }

    /// Pure-black OLED dark palette (`bg = #000000`, subtle `#0A0A0C` / `#121216` surfaces).
    pub fn oled() -> Self {
        palette_for_theme_options(true, true, "", true, false, 100)
    }

    /// Active accent color with explicit opacity `a`.
    #[inline]
    pub fn accent_alpha(&self, a: f32) -> Hsla {
        hexa(self.accent_fg_rgb, a)
    }

    /// Semantic destructive red with explicit opacity `a`.
    #[inline]
    pub fn danger_alpha(&self, a: f32) -> Hsla {
        let base = if self.is_dark { 0xff6961 } else { 0xd70015 };
        hexa(base, a)
    }

    /// Semantic success green with explicit opacity `a`.
    #[inline]
    pub fn green_alpha(&self, a: f32) -> Hsla {
        let base = if self.is_dark { 0x30d158 } else { 0x116f29 };
        hexa(base, a)
    }

    /// Semantic warning amber with explicit opacity `a`.
    #[inline]
    pub fn amber_alpha(&self, a: f32) -> Hsla {
        let base = if self.is_dark { 0xffb340 } else { 0x9a5500 };
        hexa(base, a)
    }

    /// Semantic purple accent with explicit opacity `a`.
    #[inline]
    pub fn purple_alpha(&self, a: f32) -> Hsla {
        let base = if self.is_dark { 0xbf5af2 } else { 0xaf52de };
        hexa(base, a)
    }

    /// Subtle accent hairline border for active chips, tabs, and cards.
    #[inline]
    pub fn accent_border(&self) -> Hsla {
        self.accent_alpha(if self.is_dark { 0.32 } else { 0.24 })
    }

    /// Stronger accent border for focused controls and selected pills.
    #[inline]
    pub fn accent_border_strong(&self) -> Hsla {
        self.accent_alpha(if self.is_dark { 0.50 } else { 0.40 })
    }

    /// Accent-tinted hover surface fill.
    #[inline]
    pub fn accent_hover(&self) -> Hsla {
        self.accent_alpha(if self.is_dark { 0.22 } else { 0.14 })
    }

    /// Soft accent focus or jump-highlight ring.
    #[inline]
    pub fn accent_ring(&self) -> Hsla {
        self.accent_alpha(if self.is_dark { 0.42 } else { 0.30 })
    }

    /// Active border for frameless navigation dock buttons.
    #[inline]
    pub fn rail_active_border(&self) -> Hsla {
        if self.is_dark {
            hexa(0xffffff, 0.12)
        } else {
            hexa(0x000000, 0.08)
        }
    }

    /// High-contrast text color suitable inside a solid white or dark badge.
    #[inline]
    pub fn white(&self) -> Hsla {
        hex(0xffffff)
    }

    /// Subtle white tint with explicit alpha (for dark stage overlays & specular highlights).
    #[inline]
    pub fn white_alpha(&self, a: f32) -> Hsla {
        hexa(0xffffff, a)
    }

    /// Subtle black tint with explicit alpha (for scrims & shadows).
    #[inline]
    pub fn black_alpha(&self, a: f32) -> Hsla {
        hexa(0x000000, a)
    }

    /// Windows / Linux standard red close-button hover and active fills.
    #[inline]
    pub fn window_close_hover(&self) -> Hsla {
        hex(0xe81123)
    }

    #[inline]
    pub fn window_close_active(&self) -> Hsla {
        hex(0xc50f1f)
    }

    /// Accessible purple foreground ink on dark/light surfaces.
    #[inline]
    pub fn purple_fg(&self) -> Hsla {
        if self.is_dark {
            hex(0xa78bfa)
        } else {
            hex(0x6d28d9)
        }
    }

    /// Accessible blue link ink inside message bubbles (adapts automatically inside outbound bubbles).
    #[inline]
    pub fn link_fg(&self) -> Hsla {
        if self.in_mine_bubble {
            self.mine_ink
        } else if self.is_dark {
            hex(0x8ecaff)
        } else {
            hex(0x0056d6)
        }
    }

    /// Semantic orange pin marker and storage breakdown inks (WCAG AA calibrated for dark & light).
    #[inline]
    pub fn pin_orange(&self) -> Hsla {
        if self.is_dark {
            hex(0xfb923c)
        } else {
            hex(0xb84a00)
        }
    }

    #[inline]
    pub fn storage_db_slate(&self) -> Hsla {
        if self.is_dark {
            hex(0x94a3b8)
        } else {
            hex(0x475569)
        }
    }

    #[inline]
    pub fn storage_legacy_amber(&self) -> Hsla {
        if self.is_dark {
            hex(0xfbbf24)
        } else {
            hex(0x9a4f00)
        }
    }

    /// Subtle neutral tint adapted for dark (white tint) vs light (slate tint) surfaces.
    #[inline]
    pub fn neutral_tint(&self, dark_a: f32, light_a: f32) -> Hsla {
        if self.is_dark {
            hexa(0xffffff, dark_a)
        } else {
            hexa(0x0f172a, light_a)
        }
    }

    /// Opaque content-layer sheet / modal surface (`panel2` in dark mode, pure white in light mode).
    /// Keeps modal content legible without glass bleed-through per Apple HIG materials hierarchy.
    #[inline]
    pub fn sheet_bg(&self) -> Hsla {
        if self.is_dark {
            self.panel2
        } else {
            self.white()
        }
    }

    /// Translucent dark pill background over photos/videos.
    #[inline]
    pub fn media_badge_bg(&self) -> Hsla {
        hexa(0x09090b, 0.74)
    }

    /// Subtle tinted banner header surface for profile / person cards.
    #[inline]
    pub fn card_banner_bg(&self) -> Hsla {
        if self.is_dark {
            hex(0x13223b)
        } else {
            hex(0xdbeafe)
        }
    }

    /// Subtle elevated slate pill background used in system/event messages.
    #[inline]
    pub fn system_pill_bg(&self) -> Hsla {
        if self.is_dark {
            hexa(0x1a1a20, 0.82)
        } else {
            hexa(0x0f172a, 0.06)
        }
    }

    /// Three-dot typing indicator shades calibrated for dark and light chat canvases.
    #[inline]
    pub fn typing_dots(&self) -> [Hsla; 3] {
        if self.is_dark {
            [
                hexa(0x94a3b8, 0.38),
                hexa(0xcbd5e1, 0.58),
                hexa(0xe2e8f0, 0.76),
            ]
        } else {
            [
                hexa(0x64748b, 0.34),
                hexa(0x475569, 0.54),
                hexa(0x334155, 0.72),
            ]
        }
    }

    /// Dark cinema / call stage semantic helpers (consistent across Light & Dark themes).
    #[inline]
    pub fn stage_bg_alpha(&self, a: f32) -> Hsla {
        hexa(0x090c14, a)
    }

    #[inline]
    pub fn stage_panel(&self) -> Hsla {
        hex(0x141418)
    }

    #[inline]
    pub fn stage_card(&self) -> Hsla {
        hex(0x10192b)
    }

    #[inline]
    pub fn stage_card_grad(&self) -> (Hsla, Hsla) {
        (hex(0x142648), hex(0x080f1d))
    }

    #[inline]
    pub fn stage_accent(&self) -> Hsla {
        hex(0x0071e3)
    }

    #[inline]
    pub fn stage_accent_hover(&self) -> Hsla {
        hex(0x005bbf)
    }

    #[inline]
    pub fn stage_accent_fg(&self) -> Hsla {
        hex(0x93c5fd)
    }

    #[inline]
    pub fn stage_accent_alpha(&self, a: f32) -> Hsla {
        hexa(0x2997ff, a)
    }

    #[inline]
    pub fn stage_success_solid(&self) -> Hsla {
        hex(0x15803d)
    }

    #[inline]
    pub fn stage_success_hover(&self) -> Hsla {
        hex(0x166534)
    }

    #[inline]
    pub fn stage_success_fg(&self) -> Hsla {
        hex(0x86efac)
    }

    #[inline]
    pub fn stage_success_alpha(&self, a: f32) -> Hsla {
        hexa(0x22c55e, a)
    }

    #[inline]
    pub fn stage_danger_hover(&self) -> Hsla {
        hex(0xb80012)
    }

    #[inline]
    pub fn stage_danger_fg(&self) -> Hsla {
        hex(0xfca5a5)
    }

    #[inline]
    pub fn stage_danger_alpha(&self, a: f32) -> Hsla {
        hexa(0xf05d67, a)
    }

    #[inline]
    pub fn stage_info(&self) -> Hsla {
        hex(0x38bdf8)
    }

    #[inline]
    pub fn stage_info_alpha(&self, a: f32) -> Hsla {
        hexa(0x38bdf8, a)
    }

    /// Derive a high-contrast ink-adapted palette for content rendered inside a vibrant outbound
    /// (`mine`) bubble so text, mentions, links, quotes, voice waveforms, files, and timestamps
    /// stay crisp on both Apple System Blue and any custom 2D HSV accent color.
    pub fn for_mine_bubble(self) -> Self {
        let dark_ink = self.mine_ink == hex(0x111113);
        let mut p = self;
        p.in_mine_bubble = true;
        p.text = self.mine_ink;
        p.text2 = self.mine_ink;
        p.muted = self.mine_muted;
        p.faint = self.mine_muted;
        p.accent_fg = self.mine_ink;
        p.star = self.mine_ink;
        p.danger_fg = self.mine_ink;
        p.green_fg = self.mine_ink;
        p.amber_fg = self.mine_ink;
        p.teal_fg = self.mine_ink;
        p.accent_soft = if dark_ink {
            hexa(0x000000, 0.12)
        } else {
            hexa(0xffffff, 0.18)
        };
        p.border = if dark_ink {
            hexa(0x000000, 0.16)
        } else {
            hexa(0xffffff, 0.22)
        };
        p.line_soft = if dark_ink {
            hexa(0x000000, 0.12)
        } else {
            hexa(0xffffff, 0.16)
        };
        p.surface = if dark_ink {
            hexa(0x000000, 0.08)
        } else {
            hexa(0xffffff, 0.14)
        };
        p.surface2 = if dark_ink {
            hexa(0x000000, 0.12)
        } else {
            hexa(0xffffff, 0.18)
        };
        p.surface3 = if dark_ink {
            hexa(0x000000, 0.18)
        } else {
            hexa(0xffffff, 0.24)
        };
        p.hover_subtle = if dark_ink {
            hexa(0x000000, 0.10)
        } else {
            hexa(0xffffff, 0.16)
        };
        p
    }
}

/// Check whether the raw theme string is explicitly set to `"light"`.
#[inline]
pub fn is_light_theme(theme: &str) -> bool {
    theme.trim().eq_ignore_ascii_case("light")
}

/// Resolve effective dark-mode state from `theme` (`"dark"` | `"light"` | `"system"`)
/// and live OS appearance `system_is_dark`.
#[inline]
pub fn resolve_is_dark(theme: &str, system_is_dark: bool) -> bool {
    match theme.trim().to_ascii_lowercase().as_str() {
        "light" => false,
        "system" => system_is_dark,
        _ => true,
    }
}

/// Derive WCAG AA-calibrated primary fill, hover fill, link/foreground, and outbound-bubble
/// colors from an optional custom hex accent string across standard and Increased Contrast modes.
fn derive_accent_set(
    is_dark: bool,
    is_oled: bool,
    accent_hex: &str,
    high_contrast: bool,
) -> (u32, u32, u32, u32, u32, u32) {
    let min_ratio = if high_contrast { 7.0 } else { 4.55 };
    let surface2_bg = if is_dark {
        if is_oled {
            0x121216
        } else if high_contrast {
            0x242428
        } else {
            0x2a2a2f
        }
    } else if high_contrast {
        0xe5e5ea
    } else {
        0xebebf0
    };

    if let Some(custom) = parse_hex_rgb(accent_hex) {
        let (accent_rgb, ink_rgb) = calibrate_fill_for_contrast(custom, min_ratio);
        let raw_hover = if ink_rgb == 0xffffff {
            shift_rgb_value(accent_rgb, 0.86)
        } else {
            shift_rgb_value(accent_rgb, 1.10)
        };
        let (hover_rgb, _) = calibrate_fill_for_contrast(raw_hover, min_ratio);
        let fg_rgb = calibrate_fg_for_contrast(custom, surface2_bg, is_dark, min_ratio);
        let mine_rgb = accent_rgb;
        let mine_ink_rgb = ink_rgb;
        (
            accent_rgb,
            hover_rgb,
            fg_rgb,
            ink_rgb,
            mine_rgb,
            mine_ink_rgb,
        )
    } else if is_dark {
        if high_contrast {
            // High Contrast Apple Dark Blue: fill #074EA8 (7.88:1), fg #8CC4FF (9.2:1 on surface2).
            (0x074ea8, 0x053d87, 0x8cc4ff, 0xffffff, 0x074ea8, 0xffffff)
        } else {
            // Calibrated Apple Dark Blue: fill #0A66D6 (5.41:1), hover #0856B8 (6.92:1), fg #5AADFF (5.06:1 on surface3).
            (0x0a66d6, 0x0856b8, 0x5aadff, 0xffffff, 0x0a66d6, 0xffffff)
        }
    } else if high_contrast {
        // High Contrast Apple Light Blue: fill #004999 (8.70:1), hover #003B7A, fg #004999 (6.93:1).
        (0x004999, 0x003b7a, 0x004999, 0xffffff, 0x004999, 0xffffff)
    } else {
        // Apple Accessible Blue Light: fill #0066CC (5.57:1), hover #0055B3 (7.12:1), fg #005BBF (5.44:1).
        (0x0066cc, 0x0055b3, 0x005bbf, 0xffffff, 0x0066cc, 0xffffff)
    }
}

/// Build an Apple HIG-calibrated palette for exact appearance, accent, translucency,
/// Increased Contrast, and UI text scale options.
pub fn palette_for_options(
    is_dark: bool,
    accent_hex: &str,
    translucent: bool,
    high_contrast: bool,
    ui_scale_pct: u16,
) -> Palette {
    palette_for_theme_options(
        is_dark,
        false,
        accent_hex,
        translucent,
        high_contrast,
        ui_scale_pct,
    )
}

/// Build an Apple HIG-calibrated palette supporting `"oled"` pure-black dark mode alongside
/// Graphite Dark and Pure Alabaster Light.
pub fn palette_for_theme_options(
    is_dark: bool,
    is_oled: bool,
    accent_hex: &str,
    translucent: bool,
    high_contrast: bool,
    ui_scale_pct: u16,
) -> Palette {
    let oled = is_dark && is_oled;
    let effective_translucent = translucent && !high_contrast && !oled;
    let scale = ui_scale_pct.clamp(80, 200);
    let (accent_rgb, hover_rgb, fg_rgb, ink_rgb, mine_rgb, mine_ink_rgb) =
        derive_accent_set(is_dark, oled, accent_hex, high_contrast);
    let mine_muted = if mine_ink_rgb == 0xffffff {
        if high_contrast {
            hex(0xffffff)
        } else {
            hexa(0xffffff, 0.90)
        }
    } else if high_contrast {
        hex(0x000000)
    } else {
        hexa(0x111113, 0.84)
    };

    let hc = |hi: u32, normal: u32| hex(if high_contrast { hi } else { normal });
    let dark_tone = |ol: u32, hi: u32, normal: u32| {
        hex(if oled {
            ol
        } else if high_contrast {
            hi
        } else {
            normal
        })
    };

    if is_dark {
        Palette {
            is_dark: true,
            translucent: effective_translucent,
            high_contrast,
            reduce_motion: false,
            in_mine_bubble: false,
            ui_scale_pct: scale,
            accent_rgb,
            accent_fg_rgb: fg_rgb,

            // Apple Graphite Dark or Pure Black OLED (`#000000` / `#0A0A0C` / `#121216`)
            bg: if oled {
                hex(0x000000)
            } else if effective_translucent {
                hexa(0x141416, 0.76)
            } else {
                hc(0x121214, 0x151517)
            },
            bg_solid: dark_tone(0x000000, 0x121214, 0x151517),
            bg2: if oled {
                hex(0x060608)
            } else if effective_translucent {
                hexa(0x1b1b1e, 0.86)
            } else {
                hc(0x18181c, 0x1b1b1e)
            },
            rail: if oled {
                hex(0x000000)
            } else if effective_translucent {
                hexa(0x141416, 0.0)
            } else {
                hc(0x121214, 0x151517)
            },
            rail_fg: hc(0xc7c7cc, 0xa1a1a8),
            rail_hover: hexa(0xffffff, if high_contrast { 0.14 } else { 0.07 }),
            rail_active: hexa(0xffffff, if high_contrast { 0.22 } else { 0.12 }),
            panel2: dark_tone(0x0a0a0c, 0x1a1a1e, 0x1f1f23),
            chat_bg: dark_tone(0x000000, 0x121214, 0x1a1a1d),
            surface: dark_tone(0x0a0a0c, 0x1c1c20, 0x222226),
            surface2: dark_tone(0x121216, 0x242428, 0x2a2a2f),
            surface3: dark_tone(0x1b1b22, 0x323238, 0x36363c),
            glass: if !effective_translucent {
                dark_tone(0x0a0a0c, 0x1c1c20, 0x222226)
            } else {
                hexa(0x222226, 0.90)
            },
            popover_bg: if !effective_translucent {
                dark_tone(0x121216, 0x1e1e22, 0x242428)
            } else {
                hexa(0x242428, 0.94)
            },
            border: hexa(
                0xffffff,
                if high_contrast {
                    0.34
                } else if oled {
                    0.12
                } else {
                    0.10
                },
            ),
            line_soft: hexa(0xffffff, if high_contrast { 0.22 } else { 0.07 }),
            border_strong: hexa(
                0xffffff,
                if high_contrast {
                    0.48
                } else if oled {
                    0.20
                } else {
                    0.18
                },
            ),
            specular_top: hexa(0xffffff, if high_contrast { 0.22 } else { 0.11 }),
            pinned_bg: if !effective_translucent {
                dark_tone(0x0a0a0c, 0x1c1c20, 0x222226)
            } else {
                hexa(0x222226, 0.88)
            },
            composer_bg: dark_tone(0x0a0a0c, 0x1c1c20, 0x222226),
            hover_subtle: hexa(0xffffff, if high_contrast { 0.12 } else { 0.06 }),
            active_subtle: hexa(0xffffff, if high_contrast { 0.18 } else { 0.11 }),

            text: hc(0xffffff, 0xf5f5f7),
            text2: hc(0xebebf0, 0xd1d1d6),
            muted: hc(0xc7c7cc, 0xa1a1a8),
            faint: hc(0xc4c4cc, 0xa3a3ac),

            accent: hex(accent_rgb),
            accent2: hex(hover_rgb),
            accent_fg: hex(fg_rgb),
            accent_soft: hexa(fg_rgb, if high_contrast { 0.26 } else { 0.17 }),
            accent_ink: hex(ink_rgb),
            badge: hc(0xa80010, 0xd70015),
            green: hex(0x30d158),
            green_fg: hex(0x30d158),
            mine: hex(mine_rgb),
            mine_ink: hex(mine_ink_rgb),
            mine_muted,
            mine_border: hexa(0xffffff, if high_contrast { 0.30 } else { 0.08 }),

            danger: hc(0xa80010, 0xd70015),
            danger_fg: hc(0xff948d, 0xff6961),
            star: hex(0xffd60a),
            amber: hex(0xffb340),
            amber_fg: hex(0xffb340),
            purple: hex(0xbf5af2),
            pink: hex(0xff6482),
            teal: hex(0x64d2ff),
            teal_fg: hex(0x64d2ff),
            overlay: hexa(0x000000, if high_contrast { 0.72 } else { 0.58 }),

            stage_bg: hex(0x0f1115),
            stage_surface: hexa(0xffffff, if high_contrast { 0.18 } else { 0.10 }),
            stage_surface_hover: hexa(0xffffff, if high_contrast { 0.28 } else { 0.18 }),
            stage_glass: if !effective_translucent {
                hex(0x16181e)
            } else {
                hexa(0x1a1c22, 0.84)
            },
            stage_border: hexa(0xffffff, if high_contrast { 0.36 } else { 0.14 }),
            stage_text: hex(0xf5f5f7),
            stage_muted: hexa(0xffffff, if high_contrast { 0.86 } else { 0.72 }),
            stage_danger: hex(0xd70015),
            stage_success: hex(0x30d158),
        }
    } else {
        Palette {
            is_dark: false,
            translucent: effective_translucent,
            high_contrast,
            reduce_motion: false,
            in_mine_bubble: false,
            ui_scale_pct: scale,
            accent_rgb,
            accent_fg_rgb: fg_rgb,

            // Apple Pure Alabaster Light (translucent over Vibrancy / MicaAlt)
            bg: if effective_translucent {
                hexa(0xf0f0f5, 0.78)
            } else {
                hc(0xeaeaef, 0xededf2)
            },
            bg_solid: hc(0xeaeaef, 0xededf2),
            bg2: if effective_translucent {
                hexa(0xffffff, 0.86)
            } else {
                hex(0xffffff)
            },
            rail: if effective_translucent {
                hexa(0xf0f0f5, 0.0)
            } else {
                hc(0xeaeaef, 0xededf2)
            },
            rail_fg: hc(0x3a3a3c, 0x5e5e63),
            rail_hover: hexa(0x000000, if high_contrast { 0.10 } else { 0.05 }),
            rail_active: hexa(0xffffff, if high_contrast { 1.0 } else { 0.90 }),
            panel2: hc(0xf0f0f4, 0xf5f5f7),
            chat_bg: hex(0xffffff),
            surface: hc(0xf0f0f4, 0xf5f5f7),
            surface2: hc(0xe5e5ea, 0xebebf0),
            surface3: hc(0xd8d8df, 0xdfdfe6),
            glass: if !effective_translucent {
                hex(0xffffff)
            } else {
                hexa(0xffffff, 0.92)
            },
            popover_bg: if !effective_translucent {
                hex(0xffffff)
            } else {
                hexa(0xffffff, 0.95)
            },
            border: if high_contrast {
                hex(0x76767c)
            } else {
                hexa(0x000000, 0.09)
            },
            line_soft: hexa(0x000000, if high_contrast { 0.24 } else { 0.06 }),
            border_strong: if high_contrast {
                hex(0x48484d)
            } else {
                hexa(0x000000, 0.16)
            },
            specular_top: hexa(0xffffff, 0.85),
            pinned_bg: if !effective_translucent {
                hc(0xf0f0f4, 0xf5f5f7)
            } else {
                hexa(0xf5f5f7, 0.92)
            },
            composer_bg: hc(0xf0f0f4, 0xf5f5f7),
            hover_subtle: hexa(0x000000, if high_contrast { 0.09 } else { 0.045 }),
            active_subtle: hexa(0x000000, if high_contrast { 0.14 } else { 0.085 }),

            text: hc(0x000000, 0x1d1d1f),
            text2: hc(0x1d1d1f, 0x3a3a3c),
            muted: hc(0x3a3a3c, 0x5e5e63),
            faint: hc(0x48484d, 0x636369),

            accent: hex(accent_rgb),
            accent2: hex(hover_rgb),
            accent_fg: hex(fg_rgb),
            accent_soft: hexa(accent_rgb, if high_contrast { 0.18 } else { 0.11 }),
            accent_ink: hex(ink_rgb),
            badge: hc(0xb50010, 0xd70015),
            green: hc(0x0d5c21, 0x116f29),
            green_fg: hc(0x0d5c21, 0x116f29),
            mine: hex(mine_rgb),
            mine_ink: hex(mine_ink_rgb),
            mine_muted,
            mine_border: hexa(accent_rgb, if high_contrast { 0.35 } else { 0.12 }),

            danger: hc(0xb50010, 0xd70015),
            danger_fg: hc(0xa8000f, 0xc91a15),
            star: hex(0x9a5500),
            amber: hex(0x9a5500),
            amber_fg: hex(0x9a5500),
            purple: hex(0x8944ab),
            pink: hex(0xc91a45),
            teal: hex(0x006d9e),
            teal_fg: hex(0x006d9e),
            overlay: hexa(0x1d1d1f, if high_contrast { 0.42 } else { 0.30 }),

            stage_bg: hex(0x0f1115),
            stage_surface: hexa(0xffffff, if high_contrast { 0.18 } else { 0.11 }),
            stage_surface_hover: hexa(0xffffff, if high_contrast { 0.28 } else { 0.20 }),
            stage_glass: if !effective_translucent {
                hex(0x16181e)
            } else {
                hexa(0x1a1c22, 0.86)
            },
            stage_border: hexa(0xffffff, if high_contrast { 0.36 } else { 0.15 }),
            stage_text: hex(0xf5f5f7),
            stage_muted: hexa(0xffffff, if high_contrast { 0.86 } else { 0.72 }),
            stage_danger: hex(0xd70015),
            stage_success: hex(0x30d158),
        }
    }
}

#[cfg(test)]
#[path = "theme_tests.rs"]
mod tests;
