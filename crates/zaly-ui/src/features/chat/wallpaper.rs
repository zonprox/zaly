//! Chat pane wallpaper resolution and full-bleed backdrop rendering.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ImageSource, ObjectFit, div, img, linear_color_stop, linear_gradient, px,
};
use zalo_domain::model::settings::WallpaperConfig;

use crate::design::media_bridge::request_local_image;
use crate::design::theme::{Palette, wallpaper_preset_stops};
use crate::design::tokens::Radius;

/// Resolved wallpaper source for the active conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectiveWallpaper {
    None,
    CustomImage(String),
    Preset(String),
}

/// Resolve per-thread override -> global custom image -> global preset.
pub fn resolve_effective_wallpaper(wp: &WallpaperConfig, tid: &str) -> EffectiveWallpaper {
    if let Some(per_thread) = wp
        .per_thread
        .get(tid)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return EffectiveWallpaper::CustomImage(per_thread.to_string());
    }
    if let Some(global) = wp
        .global_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return EffectiveWallpaper::CustomImage(global.to_string());
    }
    if let Some(preset) = wp
        .global_preset
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return EffectiveWallpaper::Preset(preset.to_string());
    }
    EffectiveWallpaper::None
}

/// Returns `true` if a custom wallpaper or preset is active for `tid`.
pub fn has_active_wallpaper(wp: &WallpaperConfig, tid: &str) -> bool {
    !matches!(
        resolve_effective_wallpaper(wp, tid),
        EffectiveWallpaper::None
    )
}

/// Render the full-bleed wallpaper layer positioned behind the chat stream and translucent composer.
pub fn render_wallpaper_backdrop(
    wp: &WallpaperConfig,
    tid: &str,
    pal: Palette,
    cx: &mut App,
) -> Option<AnyElement> {
    let opacity = if wp.opacity.is_finite() {
        wp.opacity.clamp(0.05, 1.0)
    } else {
        0.35
    };
    let brightness = if wp.brightness.is_finite() {
        wp.brightness.clamp(0.40, 1.60)
    } else {
        1.0
    };
    let brightness_veil = if brightness < 0.99 {
        Some(pal.black_alpha(((1.0 - brightness) * 0.85).clamp(0.0, 0.72)))
    } else if brightness > 1.01 {
        Some(pal.white_alpha(((brightness - 1.0) * 0.65).clamp(0.0, 0.45)))
    } else {
        None
    };

    match resolve_effective_wallpaper(wp, tid) {
        EffectiveWallpaper::None => None,
        EffectiveWallpaper::CustomImage(path) => {
            let loaded = request_local_image(&path, 1920, 0, cx);
            let inner_radius = px(Radius::PANEL - 1.0);
            let mut layer = div()
                .id("chat-wallpaper-layer")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .rounded(inner_radius)
                .overflow_hidden()
                .bg(pal.chat_bg);

            if let Some(arc_img) = loaded {
                layer = layer.child(
                    div()
                        .size_full()
                        .rounded(inner_radius)
                        .opacity(opacity)
                        .child(
                            img(ImageSource::Render(arc_img))
                                .size_full()
                                .rounded(inner_radius)
                                .object_fit(ObjectFit::Cover),
                        ),
                );
            }

            if wp.blur {
                let veil = if pal.is_dark {
                    pal.black_alpha(0.32)
                } else {
                    pal.white_alpha(0.36)
                };
                layer = layer.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .rounded(inner_radius)
                        .bg(veil)
                        .border_t_1()
                        .border_color(pal.specular_top),
                );
            }
            if let Some(bv) = brightness_veil {
                layer = layer.child(div().absolute().inset_0().rounded(inner_radius).bg(bv));
            }
            Some(layer.into_any_element())
        }
        EffectiveWallpaper::Preset(preset_id) => {
            let (top_c, bot_c) = wallpaper_preset_stops(&preset_id, pal.is_dark)?;
            let inner_radius = px(Radius::PANEL - 1.0);
            let mut layer = div()
                .id("chat-wallpaper-preset-layer")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .rounded(inner_radius)
                .overflow_hidden()
                .bg(pal.chat_bg)
                .child(div().size_full().rounded(inner_radius).opacity(opacity).bg(
                    linear_gradient(
                        145.0,
                        linear_color_stop(top_c, 0.0),
                        linear_color_stop(bot_c, 1.0),
                    ),
                ));
            if wp.blur {
                let veil = if pal.is_dark {
                    pal.black_alpha(0.18)
                } else {
                    pal.white_alpha(0.22)
                };
                layer = layer.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .rounded(inner_radius)
                        .bg(veil),
                );
            }
            if let Some(bv) = brightness_veil {
                layer = layer.child(div().absolute().inset_0().rounded(inner_radius).bg(bv));
            }
            let _ = px(0.0);
            Some(layer.into_any_element())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[test]
    fn resolve_effective_wallpaper_prefers_per_thread_over_global_and_preset() {
        let mut per_thread = BTreeMap::new();
        per_thread.insert("t1".into(), "/tmp/t1.png".into());
        let wp = WallpaperConfig {
            global_path: Some("/tmp/global.jpg".into()),
            global_preset: Some("ocean".into()),
            per_thread,
            opacity: 0.5,
            blur: false,
            brightness: 1.0,
        };
        assert_eq!(
            resolve_effective_wallpaper(&wp, "t1"),
            EffectiveWallpaper::CustomImage("/tmp/t1.png".into())
        );
        assert_eq!(
            resolve_effective_wallpaper(&wp, "t2"),
            EffectiveWallpaper::CustomImage("/tmp/global.jpg".into())
        );

        let preset_only = WallpaperConfig {
            global_path: None,
            global_preset: Some("lavender".into()),
            per_thread: BTreeMap::new(),
            opacity: 0.4,
            blur: true,
            brightness: 0.8,
        };
        assert_eq!(
            resolve_effective_wallpaper(&preset_only, "t2"),
            EffectiveWallpaper::Preset("lavender".into())
        );
        assert!(has_active_wallpaper(&preset_only, "t2"));
        assert!(!has_active_wallpaper(&WallpaperConfig::default(), "t2"));
    }
}
