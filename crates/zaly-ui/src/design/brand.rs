//! Theme-aware Zaly brand mark component aligned with the Muoi (`muoi.net`) crystal system.

use gpui::{
    AnyElement, App, ImageSource, IntoElement, ObjectFit, ParentElement, Styled, StyledImage, div,
    img, px,
};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::zaly_brand_mark as load_brand_mark;
use crate::design::theme::Palette;
use crate::design::tokens::TypeScale;

#[inline]
fn resolved_mark_size(base_px: f32, ui_scale_pct: u16) -> f32 {
    TypeScale::scaled(base_px, ui_scale_pct)
}

#[inline]
fn resolved_mark_opacity(opacity: f32, high_contrast: bool) -> f32 {
    if high_contrast {
        1.0
    } else {
        opacity.clamp(0.0, 1.0)
    }
}

/// Render the frameless, theme-aware Muoi-aligned Zaly Hex-Prism Signal Z mark.
///
/// Automatically selects the calibrated Light (`#15171c` rim, `#2c4fd1` cobalt core) or
/// Dark (`#f5f4f1` rim, `#7fa6ff` cobalt core) crystal mark from `pal.is_dark` and scales
/// proportionally with `pal.ui_scale_pct` to stay balanced with adjacent typography.
pub fn zaly_brand_mark(size_px: f32, pal: Palette, cx: &App) -> AnyElement {
    zaly_brand_mark_opacity(size_px, 1.0, pal, cx)
}

/// Render the frameless theme-aware Zaly brand mark with explicit opacity (e.g. calm empty states).
///
/// Under Increased Contrast (`pal.high_contrast`), opacity is elevated to `1.0` so the mark
/// retains full WCAG AAA edge legibility.
pub fn zaly_brand_mark_opacity(size_px: f32, opacity: f32, pal: Palette, cx: &App) -> AnyElement {
    let scaled_px = resolved_mark_size(size_px, pal.ui_scale_pct);
    let effective_opacity = resolved_mark_opacity(opacity, pal.high_contrast);

    if let Some(mark) = load_brand_mark(pal.is_dark, cx) {
        let mut el = img(ImageSource::Render(mark))
            .size(px(scaled_px))
            .object_fit(ObjectFit::Contain)
            .flex_shrink_0();
        if effective_opacity < 1.0 {
            el = el.opacity(effective_opacity);
        }
        el.into_any_element()
    } else {
        let radius = (scaled_px * 0.25).clamp(4.0, 14.0);
        let mut el = div()
            .size(px(scaled_px))
            .rounded(px(radius))
            .bg(pal.accent_soft)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(icon(
                IconKind::Chat,
                (scaled_px * 0.55).max(10.0),
                pal.accent_fg,
            ));
        if effective_opacity < 1.0 {
            el = el.opacity(effective_opacity);
        }
        el.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_mark_scales_with_ui_zoom_and_respects_high_contrast() {
        assert!((resolved_mark_size(36.0, 100) - 36.0).abs() < 0.01);
        assert!(resolved_mark_size(36.0, 150) > 36.0);
        assert!(resolved_mark_size(36.0, 80) < 36.0);
        assert!((resolved_mark_opacity(0.82, false) - 0.82).abs() < 0.001);
        assert!((resolved_mark_opacity(0.82, true) - 1.0).abs() < 0.001);
    }
}
