use super::*;
use crate::design::tokens::{ACCENT_PRESETS, composite_rgb, f32_to_rgb, wcag_contrast_ratio};

fn hsla_to_rgb24(c: Hsla) -> u32 {
    let rgba: gpui::Rgba = c.into();
    f32_to_rgb(rgba.r, rgba.g, rgba.b)
}

fn hsla_contrast(fg: Hsla, bg: Hsla) -> f32 {
    let bg_rgb = hsla_to_rgb24(bg);
    let fg_rgb = hsla_to_rgb24(fg);
    let eff_fg = if fg.a < 0.999 {
        composite_rgb(fg_rgb, fg.a, bg_rgb)
    } else {
        fg_rgb
    };
    wcag_contrast_ratio(eff_fg, bg_rgb)
}

#[test]
fn palette_switches_dark_and_light_with_apple_accessible_blue_defaults() {
    let d = palette_for(true, "", true);
    let l = palette_for(false, "", true);
    assert!(d.is_dark);
    assert!(!l.is_dark);
    assert_ne!(d.bg, l.bg);
    assert_ne!(d.chat_bg, l.chat_bg);
    assert_ne!(d.mine, l.mine);
    assert_eq!(d.accent, hex(0x0a66d6));
    assert_eq!(l.accent, hex(0x0066cc));
    assert_eq!(d.mine, hex(0x0a66d6));
    assert_eq!(l.mine, hex(0x0066cc));
    assert_eq!(d.mine_ink, hex(0xffffff));
    assert_eq!(l.mine_ink, hex(0xffffff));
}

#[test]
fn all_default_and_high_contrast_palettes_pass_wcag_aa() {
    for &(is_dark, high_contrast, label) in &[
        (true, false, "Dark"),
        (false, false, "Light"),
        (true, true, "HC Dark"),
        (false, true, "HC Light"),
    ] {
        let p = palette_for_options(is_dark, "", true, high_contrast, 100);
        if high_contrast {
            assert!(!p.translucent, "{label} must disable translucency");
        }
        let pairs = [
            ("text / chat_bg", p.text, p.chat_bg),
            ("text2 / chat_bg", p.text2, p.chat_bg),
            ("muted / surface2", p.muted, p.surface2),
            ("faint / surface2", p.faint, p.surface2),
            ("accent_ink / accent", p.accent_ink, p.accent),
            ("accent_ink / accent2", p.accent_ink, p.accent2),
            ("mine_ink / mine", p.mine_ink, p.mine),
            ("mine_muted / mine", p.mine_muted, p.mine),
            ("accent_fg / surface2", p.accent_fg, p.surface2),
            ("white / danger", p.white(), p.danger),
            ("white / badge", p.white(), p.badge),
            ("danger_fg / surface", p.danger_fg, p.surface),
            ("green_fg / surface2", p.green_fg, p.surface2),
            ("amber_fg / surface", p.amber_fg, p.surface),
            ("teal_fg / surface", p.teal_fg, p.surface),
            ("pink / surface2", p.pink, p.surface2),
            ("pin_orange / surface", p.pin_orange(), p.surface),
            (
                "storage_db_slate / surface",
                p.storage_db_slate(),
                p.surface,
            ),
            (
                "storage_legacy_amber / surface",
                p.storage_legacy_amber(),
                p.surface,
            ),
            ("white / stage_danger", p.white(), p.stage_danger),
            (
                "white / stage_danger_hover",
                p.white(),
                p.stage_danger_hover(),
            ),
            (
                "white / stage_accent_hover",
                p.white(),
                p.stage_accent_hover(),
            ),
            (
                "white / stage_success_solid",
                p.white(),
                p.stage_success_solid(),
            ),
            (
                "white / stage_success_hover",
                p.white(),
                p.stage_success_hover(),
            ),
            ("stage_text / stage_bg", p.stage_text, p.stage_bg),
            ("stage_muted / stage_bg", p.stage_muted, p.stage_bg),
        ];
        for (name, fg, bg) in pairs {
            let ratio = hsla_contrast(fg, bg);
            assert!(
                ratio >= 4.5,
                "{label} pair `{name}` failed WCAG AA: {ratio:.2}:1 (< 4.5:1)"
            );
        }
    }
}

#[test]
fn all_seven_accent_presets_pass_wcag_aa_in_dark_and_light() {
    for is_dark in [true, false] {
        for preset in ACCENT_PRESETS {
            let p = palette_for_options(is_dark, preset.setting_value, true, false, 100);
            let fill_ratio = hsla_contrast(p.accent_ink, p.accent);
            let mine_ratio = hsla_contrast(p.mine_ink, p.mine);
            let fg_ratio = hsla_contrast(p.accent_fg, p.surface2);
            assert!(
                fill_ratio >= 4.5 && mine_ratio >= 4.5 && fg_ratio >= 4.5,
                "preset {} (dark={is_dark}) failed WCAG AA: fill={fill_ratio:.2}, mine={mine_ratio:.2}, fg={fg_ratio:.2}",
                preset.id
            );
        }
    }
}

#[test]
fn system_theme_resolves_from_os_appearance() {
    assert!(!resolve_is_dark("system", false));
    assert!(resolve_is_dark("system", true));
    assert!(!resolve_is_dark("light", true));
    assert!(resolve_is_dark("dark", false));
}

#[test]
fn custom_accent_color_derives_accessible_ink() {
    let purple = palette_for(true, "#af52de", true);
    assert!(hsla_contrast(purple.accent_ink, purple.accent) >= 4.5);

    let bright_yellow = palette_for(false, "#ffd60a", false);
    assert_eq!(bright_yellow.accent_ink, hex(0x111113));
    assert_eq!(bright_yellow.mine_ink, hex(0x111113));
    assert!(hsla_contrast(bright_yellow.accent_ink, bright_yellow.accent) >= 4.5);
}

#[test]
fn msg_font_px_maps_sizes() {
    assert_eq!(msg_font_px("small"), 13.0);
    assert_eq!(msg_font_px("medium"), 14.0);
    assert_eq!(msg_font_px("large"), 16.0);
    assert_eq!(msg_font_px(""), 14.0);
}

#[test]
fn hex_and_hexa_preserve_alpha() {
    let opaque = hex(0x0066cc);
    assert!((opaque.a - 1.0).abs() < 1e-4);
    let soft = hexa(0x0066cc, 0.16);
    assert!((soft.a - 0.16).abs() < 1e-4);
    assert_eq!(dark_palette().accent_alpha(0.5), hexa(0x5aadff, 0.5));
    assert_eq!(light_palette().accent_alpha(0.5), hexa(0x005bbf, 0.5));
}

#[test]
fn reduce_transparency_forces_opaque_glass_surfaces() {
    for is_dark in [true, false] {
        let p = palette_for_options(is_dark, "", false, false, 100);
        assert!(!p.translucent);
        assert!((p.glass.a - 1.0).abs() < 1e-4);
        assert!((p.popover_bg.a - 1.0).abs() < 1e-4);
        assert!((p.pinned_bg.a - 1.0).abs() < 1e-4);
        assert!((p.stage_glass.a - 1.0).abs() < 1e-4);
    }
}

#[test]
fn mine_bubble_and_static_badges_pass_wcag_aa() {
    for is_dark in [true, false] {
        for preset in ACCENT_PRESETS {
            let p = palette_for_options(is_dark, preset.setting_value, true, false, 100);
            let mb = p.for_mine_bubble();
            assert!(hsla_contrast(mb.link_fg(), mb.mine) >= 4.5);
            assert!(hsla_contrast(mb.star, mb.mine) >= 4.5);
            assert!(hsla_contrast(mb.accent_fg, mb.mine) >= 4.5);
            assert!(hsla_contrast(mb.danger_fg, mb.mine) >= 4.5);
        }
    }
    for ext in ["PDF", "DOC", "XLS", "PPT", "PNG", "BIN"] {
        let bg = crate::design::tokens::file_ext_badge_color(ext);
        assert!(
            hsla_contrast(hex(0xffffff), bg) >= 4.5,
            "file badge {ext} failed WCAG AA with white ink"
        );
    }
    let cg = crate::design::tokens::call_action_gradients();
    for (name, bg) in [
        ("accept_top", cg.accept.0),
        ("accept_bot", cg.accept.1),
        ("decline_top", cg.decline.0),
        ("decline_bot", cg.decline.1),
    ] {
        assert!(
            hsla_contrast(hex(0xffffff), bg) >= 4.5,
            "call gradient {name} failed WCAG AA with white ink"
        );
    }
}

#[test]
fn oled_palette_uses_pure_black_surfaces_and_passes_wcag_aa() {
    let o = Palette::oled();
    assert!(o.is_dark);
    assert_eq!(o.bg, hex(0x000000));
    assert_eq!(o.bg_solid, hex(0x000000));
    assert_eq!(o.chat_bg, hex(0x000000));
    assert_eq!(o.rail, hex(0x000000));
    assert_eq!(o.surface, hex(0x0a0a0c));
    assert_eq!(o.surface2, hex(0x121216));
    assert_eq!(oled_palette().bg, hex(0x000000));
    assert!(hsla_contrast(o.text, o.chat_bg) >= 4.5);
    assert!(hsla_contrast(o.muted, o.surface2) >= 4.5);
    assert!(hsla_contrast(o.accent_fg, o.surface2) >= 4.5);
    assert!(hsla_contrast(o.mine_ink, o.mine) >= 4.5);
    assert_eq!(o.fs(12.0), px(12.0));
    let mut scaled = o;
    scaled.ui_scale_pct = 90;
    assert_eq!(scaled.fs(10.0), px(10.0));
    assert_eq!(scaled.fs(20.0), px(18.0));
}

#[test]
fn selection_highlight_contrasts_with_both_mine_and_surface2_across_accents() {
    for is_dark in [true, false] {
        for is_oled in [false, true] {
            if !is_dark && is_oled {
                continue;
            }
            for preset in ACCENT_PRESETS {
                let p = palette_for_theme_options(
                    is_dark,
                    is_oled,
                    preset.setting_value,
                    false,
                    false,
                    100,
                );
                let sel = compute_selection_color(p);
                let sel_rgb = hsla_to_rgb24(sel);
                let mine_rgb = hsla_to_rgb24(p.mine);
                let surf_rgb = hsla_to_rgb24(p.surface2);
                let comp_mine = composite_rgb(sel_rgb, sel.a, mine_rgb);
                let comp_surf = composite_rgb(sel_rgb, sel.a, surf_rgb);

                let mine_sep = wcag_contrast_ratio(comp_mine, mine_rgb);
                let surf_sep = wcag_contrast_ratio(comp_surf, surf_rgb);
                assert!(
                    mine_sep >= 1.35,
                    "preset {} (dark={is_dark}, oled={is_oled}) selection blends into mine ({mine_sep:.2})",
                    preset.id
                );
                assert!(
                    surf_sep >= 1.25,
                    "preset {} (dark={is_dark}, oled={is_oled}) selection blends into surface2 ({surf_sep:.2})",
                    preset.id
                );
                assert!(
                    wcag_contrast_ratio(hsla_to_rgb24(p.mine_ink), comp_mine) >= 3.0,
                    "preset {} selection breaks mine_ink legibility",
                    preset.id
                );
                assert!(
                    wcag_contrast_ratio(hsla_to_rgb24(p.text), comp_surf) >= 3.0,
                    "preset {} selection breaks surface2 text legibility",
                    preset.id
                );
            }
        }
    }

    // Bright yellow custom accent (#ffd60a) also preserves selection legibility & separation.
    let yellow = palette_for(false, "#ffd60a", false);
    let sel_y = compute_selection_color(yellow);
    let comp_y = composite_rgb(hsla_to_rgb24(sel_y), sel_y.a, hsla_to_rgb24(yellow.mine));
    assert!(wcag_contrast_ratio(comp_y, hsla_to_rgb24(yellow.mine)) >= 1.35);
    assert!(wcag_contrast_ratio(hsla_to_rgb24(yellow.mine_ink), comp_y) >= 3.0);
}

#[test]
fn ui02_all_modes_fg_inks_pass_wcag_aa_across_surfaces() {
    let modes = [
        (
            "light-default",
            palette_for_theme_options(false, false, "", true, false, 100),
        ),
        (
            "light-hc",
            palette_for_theme_options(false, false, "", true, true, 100),
        ),
        (
            "dark-default",
            palette_for_theme_options(true, false, "", true, false, 100),
        ),
        (
            "dark-hc",
            palette_for_theme_options(true, false, "", true, true, 100),
        ),
        (
            "oled-default",
            palette_for_theme_options(true, true, "", false, false, 100),
        ),
        (
            "oled-hc",
            palette_for_theme_options(true, true, "", false, true, 100),
        ),
    ];

    for (mode_name, pal) in modes {
        let surfaces = [
            ("chat_bg", pal.chat_bg),
            ("surface", pal.surface),
            ("surface2", pal.surface2),
            ("surface3", pal.surface3),
        ];
        let inks = [
            ("text", pal.text),
            ("text2", pal.text2),
            ("muted", pal.muted),
            ("accent_fg", pal.accent_fg),
            ("danger_fg", pal.danger_fg),
            ("green_fg", pal.green_fg),
            ("amber_fg", pal.amber_fg),
        ];
        for (surf_name, bg) in surfaces {
            for (ink_name, fg) in inks {
                let ratio = hsla_contrast(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "[{mode_name}] ink `{ink_name}` on `{surf_name}` failed WCAG AA: {ratio:.2}:1"
                );
            }
        }
    }
}
